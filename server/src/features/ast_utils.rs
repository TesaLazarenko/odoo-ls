use crate::constants::{BuildSteps, SymType};
use crate::core::build_scheduler::BuildScheduler;
use crate::core::evaluation::{AnalyzeAstResult, Evaluation, ExprOrIdent};
use crate::core::evaluation_context::{Context, ContextKey, ContextValue};
use crate::core::symbols::symbol_keys::{FunctionKey, SourceFileKey, SymbolKey};
use crate::core::symbols::storage::SymbolTable;
use crate::core::import_resolver::{resolve_from_stmt, resolve_import_stmt};
use crate::features::node_index_ast::IndexedModule;
use crate::threads::SessionInfo;
use crate::S;
use ruff_python_ast::name::Name;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt, walk_alias, walk_except_handler, walk_parameter, walk_keyword, walk_pattern_keyword, walk_type_param, walk_pattern};
use ruff_python_ast::visitor::transformer::{Transformer, walk_comprehension, walk_expr as walk_expr_mut, walk_f_string, walk_interpolated_string_element, walk_keyword as walk_keyword_mut, walk_parameter as walk_parameter_mut, walk_parameters, walk_t_string};
use ruff_python_ast::str_prefix::StringLiteralPrefix;
use ruff_python_ast::{Alias, AtomicNodeIndex, BytesLiteral, Comprehension, ExceptHandler, Expr, ExprAttribute, ExprCall, ExprStringLiteral, ExprSubscript, FString, Identifier, InterpolatedStringElement, Keyword, Parameter, Parameters, Pattern, PatternKeyword, Stmt, StringLiteral, TString, TypeParam};
use ruff_text_size::{Ranged, TextRange, TextSize};
use tracing::warn;

/// An annotation written as a string (`"Item"`, `"list['Item']"`, `"It" "em"`), parsed as an expression whose
/// ranges are the ranges of the file. `literal_range` is the range of the whole string expression; `nested` holds
/// the same for every string literal inside it (whatever the spelling of the enclosing subscript), parsed from its
/// already decoded value.
#[derive(Clone, Debug)]
pub struct ParsedStringAnnotation {
    pub literal_range: TextRange,
    pub expr: Expr,
    pub nested: Vec<ParsedStringAnnotation>,
}

impl ParsedStringAnnotation {
    /// This annotation and the string annotations nested in it, by the range of their string literal.
    pub fn flatten(self, out: &mut Vec<(TextRange, Expr)>) {
        // Iterative: a nested chain is already bounded when parsing, but flattening does not depend on that bound.
        let mut stack = vec![self];
        while let Some(annotation) = stack.pop() {
            out.push((annotation.literal_range, annotation.expr));
            stack.extend(annotation.nested.into_iter().rev());
        }
    }
}

/// Where each byte of a decoded annotation string is in the file. A byte produced by an escape maps to the whole
/// escape (`\u0049`), a byte written as-is to its own place; an implicitly concatenated string maps one part after
/// another.
struct AnnotationMap {
    starts: Vec<u32>,
    ends: Vec<u32>,
    tail: u32,
}

impl AnnotationMap {
    fn offset(&self, at: TextSize) -> TextSize {
        let index = at.to_usize();
        let offset = self.starts.get(index).copied().unwrap_or(self.tail);
        TextSize::new(offset)
    }

    fn range(&self, range: TextRange) -> TextRange {
        if self.starts.is_empty() {
            let tail = TextSize::new(self.tail);
            return TextRange::new(tail, tail);
        }
        let start = range.start().to_usize();
        let end = range.end().to_usize();
        let start_offset = self.starts.get(start).copied().unwrap_or(self.tail);
        let end_offset = if end > start {
            self.ends.get((end - 1).min(self.ends.len() - 1)).copied().unwrap_or(start_offset)
        } else {
            start_offset
        };
        TextRange::new(TextSize::new(start_offset), TextSize::new(end_offset.max(start_offset)))
    }

    /// The span in the file of the bytes `start..end` of the decoded text this map describes.
    fn span(&self, start: usize, end: usize) -> (u32, u32) {
        if self.starts.is_empty() {
            return (self.tail, self.tail);
        }
        let source_start = self.starts.get(start).copied().unwrap_or(self.tail);
        let source_end = if end > start {
            self.ends.get((end - 1).min(self.ends.len() - 1)).copied().unwrap_or(source_start)
        } else {
            source_start
        };
        (source_start, source_end.max(source_start))
    }
}

/// The decoded content of the string literal parts, mapped to the file. `text` is the text the parts' ranges
/// refer to: the file itself, or the decoded value of an outer string annotation for a string inside it.
fn annotation_map(text: &str, parts: &[StringLiteral], outer: Option<&AnnotationMap>) -> Option<AnnotationMap> {
    let capacity = parts.iter().map(|part| part.as_str().len()).sum();
    let mut starts = Vec::with_capacity(capacity);
    let mut ends = Vec::with_capacity(capacity);
    let mut last_end = 0u32;
    let translate = |start: usize, end: usize| -> (u32, u32) {
        match outer {
            Some(outer) => outer.span(start, end),
            None => (start as u32, end as u32),
        }
    };
    for part in parts {
        let content = part.content_range();
        let content_start = content.start().to_usize();
        let content_end = content.end().to_usize();
        let raw = text.get(content_start..content_end)?;
        let decoded = part.as_str();
        let (_, content_last_end) = translate(content_start, content_end);
        last_end = content_last_end;
        if raw == decoded {
            for index in 0..decoded.len() {
                let (start, end) = translate(content_start + index, content_start + index + 1);
                starts.push(start);
                ends.push(end.max(start));
            }
            continue;
        }
        let raw_string = matches!(part.flags.prefix(), StringLiteralPrefix::Raw { .. });
        let pieces = decode_string_content(raw, decoded, raw_string)?;
        for (ch, raw_start, raw_end) in pieces {
            let (start, end) = translate(content_start + raw_start, content_start + raw_end);
            for _ in 0..ch.len_utf8() {
                starts.push(start);
                ends.push(end.max(start));
            }
        }
    }
    // The end of the content of this map's own parts, also for a nested map: the content may end before the outer
    // decoded annotation does (`list['Item']`, the nested content ends at the closing quote of `'Item'`).
    let tail = last_end;
    Some(AnnotationMap { starts, ends, tail })
}

fn read_hex(bytes: &[u8], at: &mut usize, count: usize) -> Option<u32> {
    let mut value = 0u32;
    for _ in 0..count {
        let byte = *bytes.get(*at)?;
        let digit = (byte as char).to_digit(16)?;
        value = value.checked_mul(16)?.checked_add(digit)?;
        *at += 1;
    }
    Some(value)
}

fn unicode_char(value: u32) -> Option<char> {
    match value {
        // the parser replaces surrogates with the replacement character
        0xD800..=0xDFFF => Some('\u{FFFD}'),
        _ => char::from_u32(value),
    }
}

fn push_mapped(pieces: &mut Vec<(char, usize, usize)>, decoded: &str, at: &mut usize, character: char, start: usize, end: usize) -> Option<()> {
    let actual = decoded.get(*at..)?.chars().next()?;
    if actual != character {
        return None;
    }
    *at += actual.len_utf8();
    pieces.push((character, start, end));
    Some(())
}

/// The characters of the raw content of a Python string literal and the span of each in it, checked against the
/// decoded value `decoded`. `None` when the escapes do not align with `decoded` or are malformed.
fn decode_string_content(raw: &str, decoded: &str, raw_string: bool) -> Option<Vec<(char, usize, usize)>> {
    let mut pieces = Vec::new();
    let bytes = raw.as_bytes();
    let mut index = 0;
    let mut decoded_at = 0;
    while index < raw.len() {
        let ch = raw[index..].chars().next()?;
        let start = index;
        if ch != '\\' || raw_string {
            index += ch.len_utf8();
            push_mapped(&mut pieces, decoded, &mut decoded_at, ch, start, index)?;
            continue;
        }
        index += 1;
        if index >= raw.len() {
            return None;
        }
        let escaped = raw[index..].chars().next()?;
        if escaped == '\n' {
            index += 1;
            continue;
        }
        if escaped == '\r' {
            index += 1;
            if bytes.get(index) == Some(&b'\n') {
                index += 1;
            }
            continue;
        }
        index += escaped.len_utf8();
        let character = match escaped {
            '\\' => '\\',
            '\'' => '\'',
            '"' => '"',
            'a' => '\x07',
            'b' => '\x08',
            'f' => '\x0c',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\x0b',
            '0'..='7' => {
                let mut value = escaped.to_digit(8)?;
                let mut count = 1;
                while count < 3 {
                    let Some(byte) = bytes.get(index).copied() else { break };
                    if !(b'0'..=b'7').contains(&byte) {
                        break;
                    }
                    value = value * 8 + (byte - b'0') as u32;
                    index += 1;
                    count += 1;
                }
                char::from_u32(value)?
            }
            'x' => unicode_char(read_hex(bytes, &mut index, 2)?)?,
            'u' => unicode_char(read_hex(bytes, &mut index, 4)?)?,
            'U' => unicode_char(read_hex(bytes, &mut index, 8)?)?,
            'N' => {
                if bytes.get(index) != Some(&b'{') {
                    return None;
                }
                let close = raw[index..].find('}')?;
                if close <= 1 {
                    return None;
                }
                index += close + 1;
                let character = decoded.get(decoded_at..)?.chars().next()?;
                decoded_at += character.len_utf8();
                pieces.push((character, start, index));
                continue;
            }
            other => {
                push_mapped(&mut pieces, decoded, &mut decoded_at, '\\', start, start + 1)?;
                push_mapped(&mut pieces, decoded, &mut decoded_at, other, start + 1, index)?;
                continue;
            }
        };
        push_mapped(&mut pieces, decoded, &mut decoded_at, character, start, index)?;
    }
    (decoded_at == decoded.len()).then_some(pieces)
}

struct RangeRelocator<'a>(&'a AnnotationMap);

impl Transformer for RangeRelocator<'_> {
    fn visit_expr(&self, expr: &mut Expr) {
        macro_rules! relocate {
            ($node:expr) => {
                $node.range = self.0.range($node.range)
            };
        }
        match expr {
            Expr::Call(call) => {
                call.range_start = self.0.offset(call.range_start);
                call.arguments.range = self.0.range(call.arguments.range);
            }
            Expr::Attribute(attribute) => {
                relocate!(attribute);
                attribute.attr.range = self.0.range(attribute.attr.range);
            }
            Expr::Name(name) => relocate!(name),
            Expr::Subscript(subscript) => relocate!(subscript),
            Expr::StringLiteral(string) => relocate!(string),
            Expr::BytesLiteral(bytes) => relocate!(bytes),
            Expr::NumberLiteral(node) => relocate!(node),
            Expr::BooleanLiteral(node) => relocate!(node),
            Expr::NoneLiteral(node) => relocate!(node),
            Expr::EllipsisLiteral(node) => relocate!(node),
            Expr::BoolOp(node) => relocate!(node),
            Expr::Named(node) => relocate!(node),
            Expr::BinOp(node) => relocate!(node),
            Expr::UnaryOp(node) => relocate!(node),
            Expr::Lambda(node) => relocate!(node),
            Expr::If(node) => relocate!(node),
            Expr::Dict(node) => relocate!(node),
            Expr::Set(node) => relocate!(node),
            Expr::ListComp(node) => relocate!(node),
            Expr::SetComp(node) => relocate!(node),
            Expr::DictComp(node) => relocate!(node),
            Expr::Generator(node) => relocate!(node),
            Expr::Await(node) => relocate!(node),
            Expr::Yield(node) => relocate!(node),
            Expr::YieldFrom(node) => relocate!(node),
            Expr::Compare(node) => relocate!(node),
            Expr::FString(node) => relocate!(node),
            Expr::TString(node) => relocate!(node),
            Expr::Starred(node) => relocate!(node),
            Expr::List(node) => relocate!(node),
            Expr::Tuple(node) => relocate!(node),
            Expr::Slice(node) => relocate!(node),
            Expr::IpyEscapeCommand(node) => relocate!(node),
        }
        walk_expr_mut(self, expr);
    }

    fn visit_keyword(&self, keyword: &mut Keyword) {
        keyword.range = self.0.range(keyword.range);
        if let Some(arg) = keyword.arg.as_mut() {
            arg.range = self.0.range(arg.range);
        }
        walk_keyword_mut(self, keyword);
    }

    fn visit_comprehension(&self, comprehension: &mut Comprehension) {
        comprehension.range = self.0.range(comprehension.range);
        walk_comprehension(self, comprehension);
    }

    fn visit_parameters(&self, parameters: &mut Parameters) {
        parameters.range = self.0.range(parameters.range);
        for parameter in parameters.posonlyargs.iter_mut().chain(parameters.args.iter_mut()).chain(parameters.kwonlyargs.iter_mut()) {
            parameter.range = self.0.range(parameter.range);
        }
        walk_parameters(self, parameters);
    }

    fn visit_parameter(&self, parameter: &mut Parameter) {
        parameter.range = self.0.range(parameter.range);
        parameter.name.range = self.0.range(parameter.name.range);
        walk_parameter_mut(self, parameter);
    }

    fn visit_string_literal(&self, string_literal: &mut StringLiteral) {
        string_literal.range = self.0.range(string_literal.range);
    }

    fn visit_bytes_literal(&self, bytes_literal: &mut BytesLiteral) {
        bytes_literal.range = self.0.range(bytes_literal.range);
    }

    fn visit_f_string(&self, f_string: &mut FString) {
        f_string.range = self.0.range(f_string.range);
        walk_f_string(self, f_string);
    }

    fn visit_t_string(&self, t_string: &mut TString) {
        t_string.range = self.0.range(t_string.range);
        walk_t_string(self, t_string);
    }

    fn visit_interpolated_string_element(&self, element: &mut InterpolatedStringElement) {
        match element {
            InterpolatedStringElement::Interpolation(interpolation) => {
                interpolation.range = self.0.range(interpolation.range);
                if let Some(format_spec) = interpolation.format_spec.as_mut() {
                    format_spec.range = self.0.range(format_spec.range);
                }
            }
            InterpolatedStringElement::Literal(literal) => {
                literal.range = self.0.range(literal.range);
            }
        }
        walk_interpolated_string_element(self, element);
    }
}

/// How many string literals an annotation may nest in another before the innermost ones are left unparsed. This
/// bounds the recursion of both parsing and flattening whichever textual spelling (escaped quotes) builds the chain.
const MAX_ANNOTATION_NESTING_DEPTH: usize = 32;

fn parse_annotation_value(value: &str, map: &AnnotationMap, literal_range: TextRange) -> Option<ParsedStringAnnotation> {
    parse_annotation_value_at_depth(value, map, literal_range, 0)
}

fn parse_annotation_value_at_depth(value: &str, map: &AnnotationMap, literal_range: TextRange, depth: usize) -> Option<ParsedStringAnnotation> {
    if depth > MAX_ANNOTATION_NESTING_DEPTH {
        return None;
    }
    let parsed = match ruff_python_parser::parse_expression(value) {
        Ok(parsed) => parsed,
        Err(_) => ruff_python_parser::parse_parenthesized_expression_range(value, TextRange::new(TextSize::ZERO, TextSize::of(value))).ok()?,
    };
    let mut expr = parsed.into_expr();
    let nested = std::cell::RefCell::new(vec![]);
    {
        struct Nested<'a> {
            value: &'a str,
            map: &'a AnnotationMap,
            nested: &'a std::cell::RefCell<Vec<ParsedStringAnnotation>>,
            depth: usize,
        }
        impl Transformer for Nested<'_> {
            fn visit_expr(&self, expr: &mut Expr) {
                if let Expr::StringLiteral(string) = expr {
                    // Parse every nested string literal, whatever the spelling of the subscript: only the
                    // resolved typing special forms (`Literal`, `Annotated`, also through aliases and shadows)
                    // say whether a nested string is an annotation, and that is PythonScopes' decision.
                    if self.depth < MAX_ANNOTATION_NESTING_DEPTH
                        && let Some(inner_map) = annotation_map(self.value, string.value.as_slice(), Some(self.map))
                    {
                        let key = self.map.range(string.range());
                        if let Some(parsed) = parse_annotation_value_at_depth(string.value.to_str(), &inner_map, key, self.depth + 1) {
                            self.nested.borrow_mut().push(parsed);
                        }
                    }
                    return;
                }
                walk_expr_mut(self, expr);
            }
        }
        let collector = Nested { value, map, nested: &nested, depth };
        collector.visit_expr(&mut expr);
    }
    let nested = nested.into_inner();
    RangeRelocator(map).visit_expr(&mut expr);
    Some(ParsedStringAnnotation { literal_range, expr, nested })
}

/// Parses a string annotation (`"Item"`, `"list['Item']"`, `"It" "em"`, escaped quotes or names) into an expression
/// whose ranges are in `text` (the whole file); every nested string literal is parsed from its value in `nested`.
pub fn parse_annotation_string(string: &ExprStringLiteral, text: &str) -> Option<ParsedStringAnnotation> {
    let map = annotation_map(text, string.value.as_slice(), None)?;
    parse_annotation_value(string.value.to_str(), &map, string.range())
}

pub struct AstUtils {}

/// How the engine evaluates a written annotation (PEP 563/649/695): the API to call and the scope/position matching
/// what `PythonArchEval` passes when it builds the annotated symbol.
#[derive(Clone, Copy)]
enum AnnotationEvalContext {
    /// A parameter or return annotation of a function.
    Function {
        function: FunctionKey,
        parent_scope: SymbolKey,
        type_params_end: Option<TextSize>,
        position: TextSize,
    },
    /// A variable or attribute annotation (`AnnAssign`) in its body scope.
    Annotation {
        scope: SymbolKey,
        position: TextSize,
    },
    /// A PEP 695 bound/default or the value of a `type` alias: always lazy, in its type-parameter/body scope.
    Lazy {
        scope: SymbolKey,
        skip_start: bool,
        position: TextSize,
    },
}

fn type_params_contain_offset(type_params: Option<&ruff_python_ast::TypeParams>, offset: TextSize) -> bool {
    let Some(type_params) = type_params else { return false; };
    type_params.type_params.iter().any(|type_param| {
        let exprs: [Option<&Expr>; 2] = match type_param {
            TypeParam::TypeVar(t) => [t.bound.as_deref(), t.default.as_deref()],
            TypeParam::ParamSpec(t) => [None, t.default.as_deref()],
            TypeParam::TypeVarTuple(t) => [None, t.default.as_deref()],
        };
        exprs.into_iter().flatten().any(|expr| expr.range().contains(offset))
    })
}

struct WrittenAnnotationVisitor<'t> {
    table: &'t SymbolTable,
    offset: TextSize,
    scope: SymbolKey,
    found: Option<AnnotationEvalContext>,
}

impl<'t> WrittenAnnotationVisitor<'t> {
    fn child_symbol(&self, name: &str, range: &TextRange) -> Option<SymbolKey> {
        self.table.get_positioned_symbol(self.scope, name, range)
    }
}

impl<'a, 't> Visitor<'a> for WrittenAnnotationVisitor<'t> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if self.found.is_some() {
            return;
        }
        match stmt {
            Stmt::FunctionDef(def) => {
                let function_scope = self
                    .child_symbol(def.name.id.as_str(), &def.range)
                    .filter(|scope| matches!(scope, SymbolKey::Function(_)));
                let function_key = match function_scope {
                    Some(SymbolKey::Function(function)) => Some(function),
                    _ => None,
                };
                let type_params = def.type_params.as_deref();
                if type_params_contain_offset(type_params, self.offset)
                    && let Some(function) = function_key
                {
                    self.found = Some(AnnotationEvalContext::Lazy {
                        scope: SymbolKey::from(function),
                        skip_start: true,
                        position: TextSize::new(u32::MAX),
                    });
                    return;
                }
                let in_parameter = def.parameters.iter().any(|parameter| {
                    parameter.annotation().is_some_and(|annotation| annotation.range().contains(self.offset))
                });
                let in_return = def.returns.as_ref().is_some_and(|returns| returns.range().contains(self.offset));
                if (in_parameter || in_return)
                    && let Some(function) = function_key
                {
                    self.found = Some(AnnotationEvalContext::Function {
                        function,
                        parent_scope: self.scope,
                        type_params_end: type_params.map(|params| params.range.end()),
                        // As in `PythonArchEval`: a parameter annotation is evaluated at the `def`, a return
                        // annotation after its signature.
                        position: if in_return { def.range.end() } else { def.range.start() },
                    });
                    return;
                }
                let previous = self.scope;
                if let Some(scope) = function_scope {
                    self.scope = scope;
                }
                for stmt in def.body.iter() {
                    self.visit_stmt(stmt);
                    if self.found.is_some() {
                        break;
                    }
                }
                self.scope = previous;
            }
            Stmt::ClassDef(def) => {
                let class_scope = self
                    .child_symbol(def.name.id.as_str(), &def.range)
                    .filter(|scope| matches!(scope, SymbolKey::Class(_)));
                if type_params_contain_offset(def.type_params.as_deref(), self.offset)
                    && let Some(scope) = class_scope
                {
                    self.found = Some(AnnotationEvalContext::Lazy {
                        scope,
                        skip_start: true,
                        position: TextSize::new(u32::MAX),
                    });
                    return;
                }
                let previous = self.scope;
                if let Some(scope) = class_scope {
                    self.scope = scope;
                }
                for stmt in def.body.iter() {
                    self.visit_stmt(stmt);
                    if self.found.is_some() {
                        break;
                    }
                }
                self.scope = previous;
            }
            Stmt::TypeAlias(alias) => {
                // A `type` statement's bounds and value are annotation scopes of the scope where the statement is
                // written: directly in a class body they see that class namespace, in a function body its locals.
                if type_params_contain_offset(alias.type_params.as_deref(), self.offset) {
                    self.found = Some(AnnotationEvalContext::Lazy {
                        scope: self.scope,
                        skip_start: false,
                        position: TextSize::new(u32::MAX),
                    });
                } else if alias.value.range().contains(self.offset) {
                    self.found = Some(AnnotationEvalContext::Lazy {
                        scope: self.scope,
                        skip_start: false,
                        position: alias.range.start(),
                    });
                }
            }
            Stmt::AnnAssign(assign) => {
                if assign.annotation.range().contains(self.offset) {
                    self.found = Some(AnnotationEvalContext::Annotation {
                        scope: self.scope,
                        position: assign.range.start(),
                    });
                }
            }
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, _: &'a Expr) {}
}

fn written_annotation_context(
    session: &SessionInfo,
    stmts: &[Stmt],
    file_symbol: SourceFileKey,
    offset: TextSize,
) -> Option<AnnotationEvalContext> {
    // Fast path for the common case (a name in code, not in an annotation): the builder recorded every annotation
    // and PEP 695 lazily evaluated range (sorted by start), so an offset outside all of them needs no AST walk.
    let table = session.st();
    let range_contains = |ranges: &[TextRange]| {
        let index = ranges.partition_point(|range| range.start() <= offset);
        index > 0 && ranges[index - 1].contains(offset)
    };
    let in_annotation = range_contains(table.annotation_ranges(file_symbol))
        || range_contains(table.lazy_type_ranges(file_symbol));
    if !in_annotation {
        return None;
    }
    let mut visitor = WrittenAnnotationVisitor {
        table,
        offset,
        scope: file_symbol.into(),
        found: None,
    };
    for stmt in stmts.iter() {
        visitor.visit_stmt(stmt);
        if visitor.found.is_some() {
            break;
        }
    }
    visitor.found
}

impl AstUtils {

    /// Whether an `except` clause of type `type_` (`None`: a bare `except:`) catches the `ImportError` of a
    /// missing module: `ImportError`, `ModuleNotFoundError`, `Exception`, `BaseException`, or a tuple of one.
    pub fn catches_import_error(type_: Option<&Expr>) -> bool {
        match type_ {
            None => true,
            Some(Expr::Name(name)) => matches!(name.id.as_str(), "ImportError" | "ModuleNotFoundError" | "Exception" | "BaseException"),
            Some(Expr::Tuple(tuple)) => tuple.elts.iter().any(|elt| AstUtils::catches_import_error(Some(elt))),
            Some(_) => false,
        }
    }



    pub fn get_symbols<'a>(session: &mut SessionInfo, py_ast: &'a IndexedModule, file_symbol: SourceFileKey, offset: u32) -> (AnalyzeAstResult, Option<TextRange>, Option<ExprOrIdent<'a>>, Option<StringContext<'a>>) {
        let mut expr: Option<ExprOrIdent<'a>> = None;
        let mut string_ctx: Option<StringContext<'a>> = None;
        for stmt in py_ast.get_stmts().iter() {
            //we have to handle imports differently as symbols are not visible in file.
            if let Some(import) = Self::import_at(stmt, offset)
                && let Some((result, range)) = Self::get_symbol_in_import(session, file_symbol, offset, import) {
                    return (result, range, None, None);
                }
            (expr, string_ctx) = ExprFinderVisitor::find_expr_at(stmt, offset);
            if expr.is_some() {
                break;
            }
        }
        let Some(expr) = expr else {
            warn!("expr not found");
            return (AnalyzeAstResult::default(), None, None, None);
        };
        let stmts = py_ast.get_stmts();
        if matches!(expr, ExprOrIdent::Expr(Expr::StringLiteral(_)))
            && let Some(annotation) = Self::string_annotation_at(session, py_ast, file_symbol, offset) {
                let mut visitor = ExprFinderVisitor { offset: TextSize::new(offset), expr: None, string_ctx: None };
                visitor.visit_expr(&annotation);
                if let Some(found) = visitor.expr {
                    // a type parameter of the `def` or `class` the annotation is of, else evaluated late: it sees
                    // the whole scope (and under lazy annotations it sees its class/function/type-parameter scope)
                    let (result, range) = Self::get_symbol_from_annotation(session, stmts, file_symbol, &found, offset);
                    // otherwise the string may be a model (`order: 'sale.order'`)
                    if result.evaluations.iter().any(|evaluation| evaluation.symbol.get_symbol_ptr().upgrade_weak(session.st()).is_some()) {
                        return (result, range, None, None);
                    }
                }
            }
        // Navigation inside a written annotation, a PEP 695 bound/default or a `type` alias value: evaluate it with
        // the same lazy annotation scope as the engine (PEP 563 skips class fields for a method annotation, PEP 649
        // sees the class namespace where appropriate, PEP 695 sees its type parameters), not as an expression read
        // eagerly at the offset. A string literal is left to the path above and to model/module strings below.
        if !matches!(expr, ExprOrIdent::Expr(Expr::StringLiteral(_)))
            && let Some(context) = written_annotation_context(session, stmts, file_symbol, TextSize::new(offset))
            && let ExprOrIdent::Expr(expr_ref) = &expr
        {
            let (result, range) = Self::eval_annotation_context(session, expr_ref, context, false);
            return (result, range, Some(expr), string_ctx);
        }
        // `def f[T](x: T) -> T`, `class C[T](Base[T])`: the type parameters are seen by the annotations and bases, that
        // see the other names where the `def` or the `class` is
        if let Some((end, names)) = Self::type_params_scope_at(stmts, TextSize::new(offset))
            && Self::root_name(&expr).is_some_and(|root| names.contains(&root)) {
                let scope = session.st().get_scope_symbol(file_symbol, offset, true);
                let (result, range) = Self::get_symbol_in(session, file_symbol, scope, &expr, end);
                return (result, range, Some(expr), string_ctx);
            }
        // the value of `type X = ...` is evaluated when it is used: it sees the names of the whole scope, X too, and
        // the type parameters of the statement
        if let Some((end, names)) = Self::type_alias_at(stmts, TextSize::new(offset)) {
            let max_infer = match Self::root_name(&expr).is_some_and(|root| names.contains(&root)) {
                true => end,
                false => TextSize::new(u32::MAX),
            };
            let (result, range) = Self::get_symbol_from_expr_at(session, file_symbol, &expr, offset, max_infer);
            return (result, range, Some(expr), string_ctx);
        }
        let (result, range) = Self::get_symbol_from_expr(session, file_symbol, &expr, offset);
        (result, range, Some(expr), string_ctx)
    }

    /// When `offset` is in the value or the type parameters of a `type X = ...` statement: its end and the names of its
    /// type parameters, that are seen there only.
    pub fn type_alias_at(stmts: &[Stmt], offset: TextSize) -> Option<(TextSize, Vec<&str>)> {
        let stmt = stmts.iter().find(|stmt| stmt.range().contains(offset))?;
        let bodies: Vec<&[Stmt]> = match stmt {
            Stmt::TypeAlias(alias) => {
                let in_params = alias.type_params.as_deref().is_some_and(|params| params.range.contains(offset));
                return (in_params || alias.value.range().contains(offset))
                    .then(|| (alias.range.end(), alias.type_params.as_deref().map(Self::type_param_names).unwrap_or_default()));
            },
            Stmt::FunctionDef(def) => vec![&def.body],
            Stmt::ClassDef(class) => vec![&class.body],
            Stmt::If(stmt) => std::iter::once(stmt.body.as_slice()).chain(stmt.elif_else_clauses.iter().map(|clause| clause.body.as_slice())).collect(),
            Stmt::Try(stmt) => [stmt.body.as_slice(), stmt.orelse.as_slice(), stmt.finalbody.as_slice()].into_iter()
                .chain(stmt.handlers.iter().map(|handler| match handler { ruff_python_ast::ExceptHandler::ExceptHandler(h) => h.body.as_slice() }))
                .collect(),
            Stmt::With(stmt) => vec![&stmt.body],
            Stmt::For(stmt) => vec![&stmt.body, &stmt.orelse],
            Stmt::While(stmt) => vec![&stmt.body, &stmt.orelse],
            Stmt::Match(stmt) => stmt.cases.iter().map(|case| &case.body[..]).collect(),
            _ => vec![],
        };
        bodies.into_iter().find_map(|body| Self::type_alias_at(body, offset))
    }

    /// The name an expression starts with: `a` of `a.b[c]`.
    pub fn root_name<'a>(expr: &ExprOrIdent<'a>) -> Option<&'a str> {
        fn of(expr: &Expr) -> Option<&str> {
            match expr {
                Expr::Name(name) => Some(name.id.as_str()),
                Expr::Attribute(attribute) => of(&attribute.value),
                Expr::Subscript(subscript) => of(&subscript.value),
                _ => None,
            }
        }
        match expr {
            ExprOrIdent::Expr(expr) => of(expr),
            ExprOrIdent::Ident(ident) => Some(ident.id.as_str()),
            ExprOrIdent::Parameter(_) => None,
        }
    }

    /// The names of PEP 695 type parameters.
    pub fn type_param_identifiers(type_params: &ruff_python_ast::TypeParams) -> Vec<&ruff_python_ast::Identifier> {
        type_params.type_params.iter().map(|type_param| match type_param {
            TypeParam::TypeVar(t) => &t.name,
            TypeParam::ParamSpec(t) => &t.name,
            TypeParam::TypeVarTuple(t) => &t.name,
        }).collect()
    }

    pub fn type_param_names(type_params: &ruff_python_ast::TypeParams) -> Vec<&str> {
        type_params.type_params.iter().map(|type_param| match type_param {
            TypeParam::TypeVar(t) => t.name.as_str(),
            TypeParam::ParamSpec(t) => t.name.as_str(),
            TypeParam::TypeVarTuple(t) => t.name.as_str(),
        }).collect()
    }

    /// The end of the PEP 695 type parameters whose scope holds `offset`, and their names: the type parameters, the
    /// annotations of their `def`, the bases of their `class` or the value of their `type`. Not the defaults nor the
    /// decorators, evaluated outside.
    pub fn type_params_scope_at(stmts: &[Stmt], offset: TextSize) -> Option<(TextSize, Vec<&str>)> {
        let stmt = stmts.iter().find(|stmt| stmt.range().contains(offset))?;
        let bodies: Vec<&[Stmt]> = match stmt {
            Stmt::FunctionDef(def) => {
                if let Some(type_params) = def.type_params.as_deref()
                    && (type_params.range.contains(offset)
                        || def.parameters.iter().any(|parameter| parameter.annotation().is_some_and(|annotation| annotation.range().contains(offset)))
                        || def.returns.as_ref().is_some_and(|returns| returns.range().contains(offset))) {
                        return Some((type_params.range.end(), Self::type_param_names(type_params)));
                    }
                vec![&def.body]
            },
            Stmt::ClassDef(def) => {
                if let Some(type_params) = def.type_params.as_deref()
                    && (type_params.range.contains(offset) || def.arguments.as_ref().is_some_and(|arguments| arguments.range.contains(offset))) {
                        return Some((type_params.range.end(), Self::type_param_names(type_params)));
                    }
                vec![&def.body]
            },
            Stmt::TypeAlias(alias) => {
                if let Some(type_params) = alias.type_params.as_deref()
                    && (type_params.range.contains(offset) || alias.value.range().contains(offset)) {
                        return Some((alias.range.end(), Self::type_param_names(type_params)));
                    }
                vec![]
            },
            Stmt::If(s) => std::iter::once(&s.body[..]).chain(s.elif_else_clauses.iter().map(|clause| &clause.body[..])).collect(),
            Stmt::For(s) => vec![&s.body, &s.orelse],
            Stmt::While(s) => vec![&s.body, &s.orelse],
            Stmt::With(s) => vec![&s.body],
            Stmt::Try(s) => std::iter::once(&s.body[..])
                .chain(s.handlers.iter().map(|ExceptHandler::ExceptHandler(handler)| &handler.body[..]))
                .chain([&s.orelse[..], &s.finalbody[..]])
                .collect(),
            Stmt::Match(s) => s.cases.iter().map(|case| &case.body[..]).collect(),
            _ => vec![],
        };
        bodies.into_iter().find_map(|body| Self::type_params_scope_at(body, offset))
    }

    /// The expression of the annotation written as a string (`x: "Item"`) at `offset`, where it is in the file.
    fn string_annotation_at(session: &SessionInfo, py_ast: &IndexedModule, file_symbol: SourceFileKey, offset: u32) -> Option<Expr> {
        let info = session.file_mgr().get_file_info(session.st().file_path(file_symbol))?;
        let text = session.file_mgr()[info].text_document()?.contents();
        crate::features::python_scopes::PythonScopes::string_annotation_at(py_ast.get_stmts(), text, TextSize::new(offset))
    }

    pub fn get_symbol_from_expr<'a>(session: &mut SessionInfo, file_symbol: SourceFileKey, expr: &ExprOrIdent<'a>, offset: u32) -> (AnalyzeAstResult, Option<TextRange>) {
        Self::get_symbol_from_expr_at(session, file_symbol, expr, offset, expr.range().end())
    }

    /// Resolves a part of an annotation written as a string: evaluated late, it may name what is declared later in the file.
    /// The type parameters of the `def` or `class` the annotation is of are its names too (`def f[T](x: "list[T]")`).
    pub fn get_symbol_from_annotation<'a>(
        session: &mut SessionInfo,
        stmts: &[Stmt],
        file_symbol: SourceFileKey,
        expr: &ExprOrIdent<'a>,
        offset: u32,
    ) -> (AnalyzeAstResult, Option<TextRange>) {
        if let Some((end, names)) = Self::type_params_scope_at(stmts, TextSize::new(offset))
            && Self::root_name(expr).is_some_and(|root| names.contains(&root))
        {
            let scope = session.st().get_scope_symbol(file_symbol, offset, true);
            return Self::get_symbol_in(session, file_symbol, scope, expr, end);
        }
        if let Some(context) = written_annotation_context(session, stmts, file_symbol, TextSize::new(offset))
            && let ExprOrIdent::Expr(parsed) = expr
            // A string literal inside a parsed annotation string (`"Literal['Item']"`, metadata of
            // `"Annotated['Item', 'meta']"`) is a value PythonScopes did not keep as an annotation string: do not
            // evaluate it as a forward reference.
            && !matches!(parsed, Expr::StringLiteral(_))
        {
            return Self::eval_annotation_context(session, parsed, context, true);
        }
        Self::get_symbol_from_expr_at(session, file_symbol, expr, offset, TextSize::new(u32::MAX))
    }

    /// Resolves `expr` in a written annotation (parameter/return annotation, `AnnAssign`, PEP 695 bound/default or
    /// `type` alias value) with the lazy evaluation scope of the engine. `None` when `expr` is not in one.
    pub fn get_symbol_from_written_annotation(
        session: &mut SessionInfo,
        stmts: &[Stmt],
        file_symbol: SourceFileKey,
        expr: &ExprOrIdent,
        offset: u32,
    ) -> Option<(AnalyzeAstResult, Option<TextRange>)> {
        let ExprOrIdent::Expr(parsed) = expr else { return None; };
        let context = written_annotation_context(session, stmts, file_symbol, TextSize::new(offset))?;
        Some(Self::eval_annotation_context(session, parsed, context, false))
    }

    fn eval_annotation_context(
        session: &mut SessionInfo,
        expr: &Expr,
        context: AnnotationEvalContext,
        late_string: bool,
    ) -> (AnalyzeAstResult, Option<TextRange>) {
        let mut dependencies: Vec<Vec<SourceFileKey>> = vec![];
        let (evaluations, diagnostics) = match context {
            AnnotationEvalContext::Function { function, parent_scope, type_params_end, position } => {
                let eval_scope = if !late_string && type_params_end.is_some() {
                    SymbolKey::from(function)
                } else {
                    parent_scope
                };
                AstUtils::build_scope(session, eval_scope);
                let position = if late_string {
                    TextSize::new(u32::MAX)
                } else {
                    type_params_end.unwrap_or(position)
                };
                Evaluation::eval_annotation_of_function(session, expr, function, eval_scope, &position, &mut dependencies)
            }
            AnnotationEvalContext::Annotation { scope, position } => {
                AstUtils::build_scope(session, scope);
                let max_infer = if late_string { TextSize::new(u32::MAX) } else { position };
                Evaluation::eval_annotation(session, expr, scope, &max_infer, &mut dependencies)
            }
            AnnotationEvalContext::Lazy { scope, skip_start, position } => {
                AstUtils::build_scope(session, scope);
                let max_infer = if late_string { TextSize::new(u32::MAX) } else { position };
                Evaluation::eval_lazy_annotation_in_scope(session, expr, scope, &max_infer, &mut dependencies, skip_start)
            }
        };
        (AnalyzeAstResult { evaluations, diagnostics }, Some(expr.range()))
    }

    fn get_symbol_from_expr_at<'a>(session: &mut SessionInfo, file_symbol: SourceFileKey, expr: &ExprOrIdent<'a>, offset: u32, max_infer: TextSize) -> (AnalyzeAstResult, Option<TextRange>) {
        let parent_symbol = session.st().get_scope_symbol(file_symbol, offset, matches!(expr, ExprOrIdent::Parameter(_)));
        Self::get_symbol_in(session, file_symbol, parent_symbol, expr, max_infer)
    }

    fn get_symbol_in<'a>(session: &mut SessionInfo, file_symbol: SourceFileKey, parent_symbol: SymbolKey, expr: &ExprOrIdent<'a>, max_infer: TextSize) -> (AnalyzeAstResult, Option<TextRange>) {
        AstUtils::build_scope(session, parent_symbol);
        let from_module;
        if let Some(module) = session.st().find_module(file_symbol) {
            from_module = ContextValue::MODULE(module.into());
        } else {
            from_module = ContextValue::BOOLEAN(false);
        }
        let mut context = Context::from_iter([
            (ContextKey::Module, from_module),
            (ContextKey::Range, ContextValue::RANGE(expr.range()))
        ]);
        let analyse_ast_result: AnalyzeAstResult = Evaluation::analyze_ast(session, expr, parent_symbol, &max_infer, &mut context, false, &mut vec![]);
        (analyse_ast_result, Some(expr.range()))
    }

    pub fn flatten_expr(expr: &Expr) -> String {
        match expr {
            Expr::Name(n) => {
                n.id.to_string()
            },
            Expr::Attribute(a) => {
                AstUtils::flatten_expr(&a.value) + "." + &a.attr
            },
            Expr::Subscript(s) => {
                let slice = match s.slice.as_ref() {
                    Expr::Tuple(t) => t.elts.iter().map(AstUtils::flatten_expr).collect::<Vec<_>>().join(", "),
                    other => AstUtils::flatten_expr(other),
                };
                format!("{}[{}]", AstUtils::flatten_expr(&s.value), slice)
            },
            Expr::Call(c) => AstUtils::flatten_expr(&c.func) + "()",
            Expr::NoneLiteral(_) => S!("None"),
            Expr::EllipsisLiteral(_) => S!("..."),
            Expr::BinOp(b) if b.op == ruff_python_ast::Operator::BitOr => {
                format!("{} | {}", AstUtils::flatten_expr(&b.left), AstUtils::flatten_expr(&b.right))
            },
            _ => {S!("//Unhandled//")}
        }
    }

    pub fn build_scope(session: &mut SessionInfo<'_>, scope: SymbolKey) {
        let SymbolKey::Function(scope) = scope else {
            return;
        };
        let parent_func = session.st().get_in_parents(scope.into(), &[SymType::FUNCTION], true);
        let scope_to_test = parent_func.map(|p| p.unwrap_function_key()).unwrap_or(scope);
        BuildScheduler::build_now(session, scope_to_test, BuildSteps::ARCH);
        BuildScheduler::build_now(session, scope_to_test, BuildSteps::ARCH_EVAL);
    }

    /// Whether `call` is `Command.create(...)` or `Command.update(...)`.
    pub fn is_command(call: &ExprCall) -> bool {
        let Expr::Attribute(attribute) = call.func.as_ref() else { return false };
        matches!(attribute.attr.as_str(), "create" | "update") && match attribute.value.as_ref() {
            Expr::Name(name) => name.id == "Command",
            Expr::Attribute(of) => of.attr.as_str() == "Command",
            _ => false,
        }
    }

    /// Whether the string given first to the function `callee` is no model, whatever its spelling: an XML id, the code of a
    /// sequence.
    pub fn names_no_model(callee: &str) -> bool {
        AstUtils::names_xml_id(callee) || matches!(callee, "next_by_code" | "_next_by_code")
    }

    /// Whether the string given first to the function `callee` is an XML id.
    pub fn names_xml_id(callee: &str) -> bool {
        matches!(callee, "ref" | "has_group" | "has_groups" | "user_has_groups" | "_for_xml_id" | "_xmlid_to_res_id" | "_xmlid_to_res_model_res_id" | "_xmlid_lookup"
            | "_render_template" | "_render_qweb_html" | "_render_qweb_pdf" | "_render_qweb_text")
    }

    /// The last word of the function that is called.
    pub fn callee_name(call: &ExprCall) -> &str {
        Self::last_name(&call.func).unwrap_or_default()
    }

    /// The last word of a name or of an attribute (`c` of `a.b.c`).
    pub fn last_name(expr: &Expr) -> Option<&str> {
        match expr {
            Expr::Name(name) => Some(name.id.as_str()),
            Expr::Attribute(attribute) => Some(attribute.attr.as_str()),
            _ => None,
        }
    }

    /// The models of the converters of a route (`'/shop/<model("product.template"):product>'`), each with its index in it.
    pub fn route_models(value: &str) -> Vec<(&str, usize)> {
        value.match_indices("<model(").filter_map(|(index, start)| {
            let start = index + start.len() + 1;
            let quote = value[..start].chars().next_back().filter(|c| matches!(c, '\'' | '"'))?;
            let model = value.get(start..)?.split(quote).next()?;
            Some((model, start))
        }).collect()
    }

    /// What a call that makes a domain of its arguments is: `Domain(...)`, `Domain.AND([...])`, `expression.OR([...])`.
    pub fn domain_call(call: &ExprCall) -> Option<DomainCall> {
        match call.func.as_ref() {
            Expr::Name(name) if name.id == "Domain" => Some(DomainCall::Domain),
            Expr::Name(name) if matches!(name.id.as_str(), "AND" | "OR") => Some(DomainCall::Operator),
            Expr::Attribute(attribute) if attribute.attr.as_str() == "Domain" => Some(DomainCall::Domain),
            Expr::Attribute(attribute) if matches!(attribute.attr.as_str(), "AND" | "OR")
                && matches!(attribute.value.as_ref(), Expr::Name(name) if matches!(name.id.as_str(), "Domain" | "expression" | "osv")) => Some(DomainCall::Operator),
            _ => None,
        }
    }

    /// The XML ids of a list of groups (`base.group_user,!module.group`), each with its index in it. Empty for another
    /// string, and for an XML id alone.
    pub fn groups_of(value: &str) -> Vec<(&str, usize)> {
        if !value.contains([',', '!']) || value.len() > 2000 {
            return vec![];
        }
        let mut groups = vec![];
        let mut start = 0;
        for part in value.split(',') {
            let group = part.trim_start_matches(|c: char| c.is_whitespace() || c == '!' || c == '-');
            let index = start + part.len() - group.len();
            let group = group.trim_end();
            let is_xml_id = group.split_once('.').is_some_and(|(module, id)| [module, id].iter().all(|name| !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')));
            if !is_xml_id {
                return vec![];
            }
            groups.push((group, index));
            start += part.len() + 1;
        }
        groups
    }

    /// Given a string literal expression, and an offset in the file, returns the corresponding index in the string.
    /// Returns `None` if the offset lies between the string parts,
    /// or on the quotes, or not written as-is, but not on the text of the string itself.
    pub fn index_in_string(string: &ExprStringLiteral, offset: TextSize) -> Option<usize> {
        let mut index = 0;
        for part in string.value.iter() {
            let text = part.content_range();
            if text.contains_inclusive(offset) && Self::is_written_as_is(part) {
                return Some(index + (offset - text.start()).to_usize());
            }
            index += part.as_str().len();
        }
        None
    }

    /// Returns the range in the file corresponding to the substring `string[start..end]` if it is contiguous and written as-is.
    pub fn range_in_file(string: &ExprStringLiteral, start: usize, end: usize) -> Option<TextRange> {
        let mut index = 0;
        for part in string.value.iter() {
            let len = part.as_str().len();
            if index <= start && end <= index + len && Self::is_written_as_is(part) {
                let text_start = part.content_range().start();
                return Some(TextRange::new(text_start + TextSize::new((start - index) as u32), text_start + TextSize::new((end - index) as u32)));
            }
            index += len;
        }
        None
    }

    /// The range of the text of `literal`, when it is written plainly: one part between one quote on each side, not
    /// empty, with neither escape nor quote in it, so that what the file writes there is the value.
    pub fn plain_content_range(literal: &ExprStringLiteral) -> Option<std::ops::Range<usize>> {
        let part = literal.as_single_part_string()?;
        let content = part.content_range();
        let one_quote = TextSize::new(1);
        let plain = content.start() - literal.range.start() == one_quote
            && literal.range.end() - content.end() == one_quote
            && !content.is_empty()
            && Self::is_written_as_is(part)
            && !part.as_str().contains(['\\', '\'', '"']);
        plain.then(|| content.to_std_range())
    }

    /// Where each byte of the value of `string` is in `text`, the text of its file, and where its end is. `None` for an
    /// escape that is not of one character (`\x41`).
    pub fn offsets_in_file(string: &ExprStringLiteral, text: &str) -> Option<Vec<usize>> {
        let mut offsets = vec![];
        for part in string.value.iter() {
            let content = part.content_range();
            let mut at = content.start().to_usize();
            if Self::is_written_as_is(part) {
                offsets.extend(at..at + part.as_str().len());
                continue;
            }
            let written = text.get(at..content.end().to_usize())?;
            let mut value = part.as_str().chars();
            let mut chars = written.chars().peekable();
            while let Some(c) = chars.next() {
                let start = at;
                at += c.len_utf8();
                if c == '\\' {
                    let escaped = chars.next()?;
                    at += escaped.len_utf8();
                    // a line that goes on
                    if escaped == '\n' {
                        continue;
                    }
                    if !matches!(escaped, '\\' | '\'' | '"' | 'n' | 't' | 'r') {
                        return None;
                    }
                }
                let character = value.next()?;
                offsets.extend(std::iter::repeat_n(start, character.len_utf8()));
            }
            if value.next().is_some() {
                return None;
            }
        }
        offsets.push(string.range.end().to_usize());
        Some(offsets)
    }

    /// Whether `part` holds exactly the text written between its quotes. Escapes like `\t` are
    /// replaced by the character they stand for, which always makes the string shorter.
    fn is_written_as_is(part: &StringLiteral) -> bool {
        part.content_range().len().to_usize() == part.as_str().len()
    }

    /// Given an identifier and an offset in the file, returns the corresponding index in the name.
    /// Returns `None` if the offset is outside the name or if the name is written differently in the file.
    ///
    /// See `index_in_string` for the equivalent function for string literals.
    pub fn index_in_name(name: &Identifier, offset: TextSize) -> Option<usize> {
        let range = name.range();
        if !range.contains_inclusive(offset) || range.len().to_usize() != name.id.len() {
            return None;
        }
        let index = (offset - range.start()).to_usize();
        name.id.is_char_boundary(index).then_some(index)
    }


    /// Given an identifier and an offset in the file,
    /// returns the string of the prefix up to the first `'.'` after the offset, with its range
    ///
    /// Example: for `foo.bar.baz` and an offset within `bar`, it would return `bar` and its range.
    /// Assuming the identifier is a dotted name, i.e. `foo.bar.baz`.
    fn dotted_prefix_at(name: &Identifier, offset: u32) -> Option<(&str, TextRange)> {
        let cursor = Self::index_in_name(name, TextSize::new(offset))?;
        let end = cursor + name.id[cursor..].find('.')?;
        let text = &name.id[..end];
        let segment_start = text.rfind('.').map_or(0, |dot| dot + 1);
        let start = name.range().start();
        Some((text, TextRange::new(start + TextSize::new(segment_start as u32), start + TextSize::new(end as u32))))
    }

    /// The import at `offset`: `stmt`, or a statement in it.
    fn import_at(stmt: &Stmt, offset: u32) -> Option<&Stmt> {
        struct Imports<'a> {
            offset: TextSize,
            found: Option<&'a Stmt>,
        }
        impl<'a> Visitor<'a> for Imports<'a> {
            fn visit_stmt(&mut self, stmt: &'a Stmt) {
                if !stmt.range().contains(self.offset) {
                    return;
                }
                match stmt {
                    Stmt::Import(_) | Stmt::ImportFrom(_) => self.found = Some(stmt),
                    _ => walk_stmt(self, stmt),
                }
            }

            fn visit_expr(&mut self, _: &'a Expr) {}
        }
        let mut imports = Imports { offset: TextSize::new(offset), found: None };
        imports.visit_stmt(stmt);
        imports.found
    }

    fn get_symbol_in_import(session: &mut SessionInfo, file_symbol: SourceFileKey, offset: u32, stmt: &Stmt) -> Option<(AnalyzeAstResult, Option<TextRange>)> {
        match stmt {
            //for all imports, the idea will be to check if we are on the last name of the import (then it has been imported already and we can fallback on it),
            //or then take the full tree to the offset symbol and resolve_import on it as it was in a 'from' clause.
            Stmt::Import(stmt) => {
                for alias in stmt.names.iter() {
                    if alias.range().contains(TextSize::new(offset)) {
                        let mut is_last = false;
                        let (to_analyze, range) = if alias.name.range().contains(TextSize::new(offset)) {
                            if let Some(prefix) = Self::dotted_prefix_at(&alias.name, offset) {
                                prefix
                            } else {
                                is_last = true;
                                (alias.name.id.as_str(), alias.name.range())
                            }
                        } else if alias.asname.is_some() && alias.asname.as_ref().unwrap().range().contains(TextSize::new(offset)) {
                            is_last = true;
                            (alias.asname.as_ref().unwrap().id.as_str(), alias.asname.as_ref().unwrap().range())
                        } else {
                            return None;
                        };
                        if !is_last {
                            //we import as a from_stmt, to refuse import of variables, as the import stmt is not complete
                            let to_analyze = Identifier { id: Name::new(to_analyze), range: TextRange::default(), node_index: AtomicNodeIndex::default() };
                            let (from_symbol, _fallback_sym, _file_tree) = resolve_from_stmt(session, file_symbol.into(), Some(&to_analyze), 0);
                            if let Some(symbols) = from_symbol {
                                let st = &session.sync_odoo.symbol_table;
                                let result = AnalyzeAstResult {
                                    evaluations: symbols.iter().map(|&symbol| Evaluation::eval_from_symbol(st, symbol, None)).collect(),
                                    diagnostics: vec![],
                                };
                                return Some((result, Some(range)));
                            }
                        } else {
                            let res = resolve_import_stmt(session, file_symbol.into(), None, &[
                                Alias { //create a dummy alias with a asname to force full import
                                    name: Identifier { id: Name::new(to_analyze), range: TextRange::default(), node_index: AtomicNodeIndex::default() },
                                    asname: Some(Identifier { id: Name::new("fake_name"), range: alias.name.range(), node_index: AtomicNodeIndex::default() }),
                                    range: alias.range(),
                                    node_index: AtomicNodeIndex::default()
                                }], 0, None);
                            let res = res.into_iter().filter(|s| s.found).collect::<Vec<_>>();
                            if !res.is_empty() {
                                let st = &session.sync_odoo.symbol_table;
                                let result = AnalyzeAstResult {
                                    evaluations: res.iter().flat_map(
                                        |s| s.symbols.iter().map(|&symbol| Evaluation::eval_from_symbol(st, symbol, None))
                                    ).collect(),
                                    diagnostics: vec![],
                                };
                                return Some((result, Some(range)));
                            }
                        }
                        return None;
                    }
                }
            },
            Stmt::ImportFrom(stmt) => {
                // the name of what is imported under another one (`from m import name as other`)
                if let Some(alias) = stmt.names.iter().find(|alias| alias.asname.is_some() && alias.name.range().contains(TextSize::new(offset))) {
                    let name = Alias { asname: None, ..alias.clone() };
                    let symbols: Vec<SymbolKey> = resolve_import_stmt(session, file_symbol.into(), stmt.module.as_ref(), std::slice::from_ref(&name), stmt.level, None)
                        .into_iter().filter(|result| result.found).flat_map(|result| result.symbols).collect();
                    let evaluations = symbols.into_iter().map(|symbol| Evaluation::eval_from_symbol(session.st(), symbol, None)).collect();
                    return Some((AnalyzeAstResult { evaluations, diagnostics: vec![] }, Some(alias.name.range())));
                }
                //only check module as names are already supported by default ast walking and name resolution
                if let Some(module) = stmt.module.as_ref() && module.range().contains(TextSize::new(offset)) {
                    let (to_analyze, range) = if module.range().contains(TextSize::new(offset)) {
                        Self::dotted_prefix_at(module, offset).unwrap_or((module.id.as_str(), module.range()))
                    } else {
                        return None;
                    };
                    let to_analyze = Identifier { id: Name::new(to_analyze), range: TextRange::default(), node_index: AtomicNodeIndex::default() };
                    let (from_symbol, _fallback_sym, _file_tree) = resolve_from_stmt(session, file_symbol.into(), Some(&to_analyze), stmt.level);
                    if let Some(symbols) = from_symbol {
                        let st = &session.sync_odoo.symbol_table;
                        let result = AnalyzeAstResult {
                            evaluations: symbols.iter().map(|&symbol| Evaluation::eval_from_symbol(st, symbol, None)).collect(),
                            diagnostics: vec![],
                        };
                        return Some((result, Some(range)));
                    }
                }
            },
            _ => {
                return None;
            }
        }
        None
    }
}

/// See [`AstUtils::domain_call`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DomainCall {
    /// of a leaf or of a domain
    Domain,
    /// of a list of domains
    Operator,
}

/// Narrowest context around a string expression in the AST
/// Used for features that need to know info about the encapsuling expression or statement
pub enum StringContext<'a> {
    /// The innermost call whose arguments contain the string
    CallArgument(&'a ExprCall),
    /// Whether the current expression is a string expression under an (annotated) assign statement setting `_order`
    ///  i.e. `_order = "..."` or `_order: str = "..."`
    ModelOrder,
    /// An attribute of a model that names a field: `_rec_name = "..."`, an element of `_rec_names_search = [...]`
    ModelField,
    /// The key of a subscript: `record["name"]`
    SubscriptKey(&'a ExprSubscript),
    /// What is assigned to an attribute: `record.line_ids = [Command.create({"name": "x"})]`
    Assigned(&'a ExprAttribute, &'a Expr),
}

impl<'a> StringContext<'a> {
    /// Try to find a `CallArgument` `StringContext` at the current statement
    /// Looks for an (annotated) assignment to `_order` with the value being a string literal
    /// Returns the `StringContext::ModelOrder` value, alongside the string expression
    pub fn try_to_model_order(stmt: &Stmt) -> Option<(Self, &ExprStringLiteral)> {
        let (target, value) = match stmt {
            Stmt::Assign(assign) => match assign.targets.as_slice() {
                [target] => (target, assign.value.as_ref()),
                _ => return None,
            },
            Stmt::AnnAssign(assign) => (assign.target.as_ref(), assign.value.as_deref()?),
            _ => return None,
        };
        if let Expr::StringLiteral(expr) = value
            && let Expr::Name(name) = target
            && name.id == "_order"
        {
            return Some((StringContext::ModelOrder, expr));
        }
        None
    }
}

impl<'a> StringContext<'a> {
    /// The context of what `stmt` assigns to an attribute, a list of commands or what may give one.
    pub fn try_to_assigned(stmt: &'a Stmt) -> Option<Self> {
        match stmt {
            Stmt::Assign(assign) if !matches!(assign.value.as_ref(), Expr::StringLiteral(_)) => match assign.targets.as_slice() {
                [Expr::Attribute(attribute)] => Some(StringContext::Assigned(attribute, &assign.value)),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether the string at `offset` is the value of an attribute of a model that names a field.
    fn is_model_field(stmt: &Stmt, offset: TextSize) -> bool {
        let (target, value) = match stmt {
            Stmt::Assign(assign) => match assign.targets.as_slice() {
                [target] => (target, assign.value.as_ref()),
                _ => return false,
            },
            Stmt::AnnAssign(assign) => match assign.value.as_deref() {
                Some(value) => (assign.target.as_ref(), value),
                None => return false,
            },
            _ => return false,
        };
        let Expr::Name(name) = target else { return false };
        let is_here = |expr: &Expr| matches!(expr, Expr::StringLiteral(string) if string.range.contains(offset));
        match name.id.as_str() {
            "_rec_name" | "_parent_name" | "_date_name" | "_fold_name" | "_active_name" => is_here(value),
            // the field of each model
            "_inherits" => match value {
                Expr::Dict(dict) => dict.items.iter().any(|item| is_here(&item.value)),
                _ => false,
            },
            "_rec_names_search" => match value {
                Expr::List(list) => list.elts.iter().any(is_here),
                Expr::Tuple(tuple) => tuple.elts.iter().any(is_here),
                _ => false,
            },
            _ => false,
        }
    }
}

pub struct ExprFinderVisitor<'a> {
    offset: TextSize,
    expr: Option<ExprOrIdent<'a>>,
    string_ctx: Option<StringContext<'a>>,
}

impl<'a> ExprFinderVisitor<'a> {
    /*
    Find expr from `stmt` at the given `offset`
    Returns: (expr, string_ctx)
        expr: the expr being searched for
        string_ctx: the narrowest context around the string at `offset`, see `StringContext`
     */
    pub fn find_expr_at(stmt: &'a Stmt, offset: u32) -> (Option<ExprOrIdent<'a>>, Option<StringContext<'a>>) {
        let mut visitor = Self {
            offset: TextSize::new(offset),
            expr: None,
            string_ctx: None,
        };
        visitor.visit_stmt(stmt);
        (visitor.expr, visitor.string_ctx)
    }

}

impl<'a> Visitor<'a> for ExprFinderVisitor<'a> {
    fn visit_expr(&mut self, expr: &'a Expr) {
        if self.expr.is_some() {
            return;
        }
        if expr.range().contains(self.offset) {
            if let Expr::Call(expr_call) = expr
                && expr_call.arguments.range().contains(self.offset)
                // the values of a command are those of the records of the call it is given to
                && !(self.string_ctx.is_some() && AstUtils::is_command(expr_call))
                // a domain is of the call it is given to
                && !(matches!(self.string_ctx, Some(StringContext::CallArgument(_))) && AstUtils::domain_call(expr_call).is_some())
            {
                self.string_ctx = Some(StringContext::CallArgument(expr_call));
            }
            if let Expr::Subscript(subscript) = expr
                && matches!(subscript.slice.as_ref(), Expr::StringLiteral(key) if key.range.contains(self.offset))
            {
                self.string_ctx = Some(StringContext::SubscriptKey(subscript));
            }
            walk_expr(self, expr);
            if self.expr.is_none() {
                self.expr = Some(ExprOrIdent::Expr(expr));
            }
        } else {
            walk_expr(self, expr);
        }
    }

    fn visit_alias(&mut self, alias: &'a Alias) {
        walk_alias(self, alias);
        if self.expr.is_none() {
            if alias.name.range().contains(self.offset) {
                self.expr = Some(ExprOrIdent::Ident(&alias.name));
            } else if let Some(ref asname) = alias.asname
                && asname.range().contains(self.offset) {
                    self.expr = Some(ExprOrIdent::Ident(asname))
                }
        }
    }

    fn visit_except_handler(&mut self, except_handler: &'a ExceptHandler) {
        walk_except_handler(self, except_handler);
        if self.expr.is_none() {
            let ExceptHandler::ExceptHandler(ref handler) = *except_handler;
            if let Some(ref ident) = handler.name
                && ident.range().contains(self.offset) {
                    self.expr = Some(ExprOrIdent::Ident(ident));
                }
        }
    }

    fn visit_parameter(&mut self, parameter: &'a Parameter) {
        walk_parameter(self, parameter);
        if self.expr.is_none() && parameter.name.range().contains(self.offset) {
            self.expr = Some(ExprOrIdent::Parameter(parameter));
        }
    }

    fn visit_keyword(&mut self, keyword: &'a Keyword) {
        walk_keyword(self, keyword);
        if self.expr.is_none()
            && let Some(ref ident) = keyword.arg
            && ident.range().contains(self.offset)
        {
            self.expr = Some(ExprOrIdent::Ident(ident));
        }
    }

    fn visit_pattern_keyword(&mut self, pattern_keyword: &'a PatternKeyword) {
        walk_pattern_keyword(self, pattern_keyword);
        if self.expr.is_none() && pattern_keyword.attr.range().contains(self.offset) {
            self.expr = Some(ExprOrIdent::Ident(&pattern_keyword.attr));
        }
    }

    fn visit_type_param(&mut self, type_param: &'a TypeParam) {
        if type_param.range().contains(self.offset) {
            if self.expr.is_none() {
                walk_type_param(self, type_param);
                let ident = match type_param {
                    TypeParam::TypeVar(t) => Some(&t.name),
                    TypeParam::ParamSpec(t) => Some(&t.name),
                    TypeParam::TypeVarTuple(t) => Some(&t.name),
                };

                if let Some(ident) = ident
                    && ident.range().contains(self.offset) {
                        self.expr = Some(ExprOrIdent::Ident(ident));
                    }

            }
        } else {
            walk_type_param(self, type_param);
        }
    }

    fn visit_pattern(&mut self, pattern: &'a Pattern) {
        if pattern.range().contains(self.offset)
            && self.expr.is_none() {
                walk_pattern(self, pattern);
                let ident  = match pattern {
                    Pattern::MatchMapping(mapping) => &mapping.rest,
                    Pattern::MatchStar(mapping) => &mapping.name,
                    Pattern::MatchAs(mapping) => &mapping.name,
                    _ => &None
                };

                if let Some(ident) = ident
                    && ident.range().contains(self.offset) {
                        self.expr = Some(ExprOrIdent::Ident(ident));
                    }
            }
    }

    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if self.expr.is_some(){
            return;
        }
        self.string_ctx = match StringContext::try_to_model_order(stmt) {
            Some((ctx, expr)) if expr.range().contains(self.offset) => Some(ctx),
            _ if StringContext::is_model_field(stmt, self.offset) => Some(StringContext::ModelField),
            _ => StringContext::try_to_assigned(stmt).filter(|_| stmt.range().contains(self.offset)),
        };
        walk_stmt(self, stmt);
        if self.expr.is_none() {
            let idents = match stmt {
                Stmt::FunctionDef(stmt) => vec![&stmt.name],
                Stmt::ClassDef(stmt) => vec![&stmt.name],
                Stmt::Global(stmt) => stmt.names.iter().collect(),
                Stmt::Nonlocal(stmt) => stmt.names.iter().collect(),
                _ => vec![],
            };

            for ident in idents {
                if ident.range().contains(self.offset) {
                    self.expr = Some(ExprOrIdent::Ident(ident));
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AnnotationMap, AstUtils, RangeRelocator, decode_string_content, parse_annotation_string};
    use ruff_python_ast::visitor::transformer::Transformer;
    use ruff_python_ast::visitor::{Visitor, walk_arguments, walk_bytes_literal, walk_comprehension, walk_expr, walk_f_string, walk_interpolated_string_element, walk_keyword, walk_parameter, walk_parameters, walk_string_literal, walk_t_string};
    use ruff_python_ast::{Arguments, BytesLiteral, Comprehension, Expr, ExprStringLiteral, FString, Identifier, InterpolatedStringElement, Keyword, Parameter, Parameters, StringLiteral, TString};
    use ruff_text_size::{Ranged, TextRange, TextSize};

    fn parse_string(code: &str) -> ExprStringLiteral {
        match ruff_python_parser::parse_expression(code).unwrap().into_expr() {
            Expr::StringLiteral(string) => string,
            other => panic!("not a string: {other:?}"),
        }
    }

    fn parse_annotation(code: &str) -> super::ParsedStringAnnotation {
        let string = parse_string(code);
        parse_annotation_string(&string, code).expect("annotation parses")
    }

    fn name_ranges(expr: &Expr) -> Vec<(String, TextRange)> {
        struct Names(Vec<(String, TextRange)>);
        impl<'a> Visitor<'a> for Names {
            fn visit_expr(&mut self, expr: &'a Expr) {
                if let Expr::Name(name) = expr {
                    self.0.push((name.id.to_string(), name.range));
                }
                walk_expr(self, expr);
            }
        }
        let mut names = Names(vec![]);
        names.visit_expr(expr);
        names.0
    }

    fn names_in_file(code: &str, expr: &Expr) -> Vec<(String, String)> {
        name_ranges(expr).into_iter().map(|(name, range)| (name, code[range].to_string())).collect()
    }

    fn expected_names(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(name, text)| (name.to_string(), text.to_string())).collect()
    }

    fn all_ranges(expr: &Expr) -> Vec<TextRange> {
        struct Ranges(Vec<TextRange>);
        impl<'a> Visitor<'a> for Ranges {
            fn visit_expr(&mut self, expr: &'a Expr) {
                self.0.push(expr.range());
                walk_expr(self, expr);
            }

            fn visit_arguments(&mut self, arguments: &'a Arguments) {
                self.0.push(arguments.range);
                walk_arguments(self, arguments);
            }

            fn visit_comprehension(&mut self, comprehension: &'a Comprehension) {
                self.0.push(comprehension.range);
                walk_comprehension(self, comprehension);
            }

            fn visit_parameters(&mut self, parameters: &'a Parameters) {
                self.0.push(parameters.range);
                for parameter in parameters.iter_non_variadic_params() {
                    self.0.push(parameter.range);
                }
                walk_parameters(self, parameters);
            }

            fn visit_parameter(&mut self, parameter: &'a Parameter) {
                self.0.push(parameter.range);
                self.0.push(parameter.name.range);
                walk_parameter(self, parameter);
            }

            fn visit_keyword(&mut self, keyword: &'a Keyword) {
                self.0.push(keyword.range);
                if let Some(arg) = &keyword.arg {
                    self.0.push(arg.range);
                }
                walk_keyword(self, keyword);
            }

            fn visit_f_string(&mut self, f_string: &'a FString) {
                self.0.push(f_string.range);
                walk_f_string(self, f_string);
            }

            fn visit_t_string(&mut self, t_string: &'a TString) {
                self.0.push(t_string.range);
                walk_t_string(self, t_string);
            }

            fn visit_interpolated_string_element(&mut self, element: &'a InterpolatedStringElement) {
                self.0.push(element.range());
                if let InterpolatedStringElement::Interpolation(interpolation) = element
                    && let Some(format_spec) = &interpolation.format_spec
                {
                    self.0.push(format_spec.range);
                }
                walk_interpolated_string_element(self, element);
            }

            fn visit_string_literal(&mut self, string_literal: &'a StringLiteral) {
                self.0.push(string_literal.range);
                walk_string_literal(self, string_literal);
            }

            fn visit_bytes_literal(&mut self, bytes_literal: &'a BytesLiteral) {
                self.0.push(bytes_literal.range);
                walk_bytes_literal(self, bytes_literal);
            }
        }
        let mut ranges = Ranges(vec![]);
        ranges.visit_expr(expr);
        ranges.0
    }

    /// Text found in the file for `needle`, a piece of the string written in `code`
    fn text_in_file<'a>(code: &'a str, needle: &str) -> Option<&'a str> {
        let string = parse_string(code);
        let start = string.value.to_str().find(needle).unwrap();
        AstUtils::range_in_file(&string, start, start + needle.len()).map(|range| &code[range])
    }

    #[test]
    fn test_groups_of() {
        assert_eq!(AstUtils::groups_of("base.a,!b.c , -d.e"), vec![("base.a", 0), ("b.c", 8), ("d.e", 15)]);
        assert_eq!(AstUtils::groups_of("!b.c"), vec![("b.c", 1)]);
        for other in ["base.a", "a, b.c", "a.b, c.d.e", "Hello, world.", ""] {
            assert!(AstUtils::groups_of(other).is_empty(), "{other}");
        }
    }

    #[test]
    fn test_range_in_file() {
        assert_eq!(text_in_file("'other_id.other_name'", "other_name"), Some("other_name"));
        assert_eq!(text_in_file("r'other_id.other_name'", "other_name"), Some("other_name"));
        assert_eq!(text_in_file("'''other_id.other_name'''", "other_name"), Some("other_name"));
        assert_eq!(text_in_file("('other_id' # é\n '.other_name')", "other_name"), Some("other_name"));
        assert_eq!(text_in_file("'other_id' '.other_name'", "id.other"), None, "split between parts");
        assert_eq!(text_in_file(r"'other_id\x2eother_name'", "other_name"), None, "escape");
        assert_eq!(text_in_file(r"'other\qid'", "id"), Some("id"), "unknown escapes stay as written");
    }

    #[test]
    fn test_index_in_string() {
        let code = "('other_id' # é\n '.other_name')";
        let string = parse_string(code);
        let index_at = |needle: &str| AstUtils::index_in_string(&string, TextSize::new(code.find(needle).unwrap() as u32));
        assert_eq!(index_at("other_name"), Some(9));
        assert_eq!(index_at("'other_id'"), None, "on a quote");
        assert_eq!(index_at("#"), None, "between the parts");

        let code = r"'name,\tid'";
        let string = parse_string(code);
        assert_eq!(AstUtils::index_in_string(&string, TextSize::new(code.find("id").unwrap() as u32)), None, "escape");
    }

    #[test]
    fn test_index_in_name() {
        let name = |id: &str, start: u32, end: u32| Identifier::new(id, TextRange::new(TextSize::new(start), TextSize::new(end)));
        // `import os`
        assert_eq!(AstUtils::index_in_name(&name("os", 7, 9), TextSize::new(8)), Some(1));
        // `import ｏｓ`: written with 6 bytes in the file, for the 2 bytes of the name `os`
        assert_eq!(AstUtils::index_in_name(&name("os", 7, 13), TextSize::new(10)), None);
    }

    #[test]
    fn test_decode_string_content_escapes() {
        let name_escape = r"\N{LATIN CAPITAL LETTER I}";
        let raw = format!("{name_escape}tem");
        let escape_len = name_escape.len();
        assert_eq!(
            decode_string_content(&raw, "Item", false),
            Some(vec![
                ('I', 0, escape_len),
                ('t', escape_len, escape_len + 1),
                ('e', escape_len + 1, escape_len + 2),
                ('m', escape_len + 2, escape_len + 3),
            ])
        );
        assert_eq!(decode_string_content(r"\u0049", "I", false), Some(vec![('I', 0, 6)]));
        assert_eq!(decode_string_content(r"\U00000049", "I", false), Some(vec![('I', 0, 10)]));
        assert_eq!(decode_string_content(r"\uD800", "\u{FFFD}", false), Some(vec![('\u{FFFD}', 0, 6)]));
        assert_eq!(decode_string_content(r"\U0000D800", "\u{FFFD}", false), Some(vec![('\u{FFFD}', 0, 10)]));
        assert_eq!(
            decode_string_content(r#"\'\"\\"#, "'\"\\", false),
            Some(vec![('\'', 0, 2), ('"', 2, 4), ('\\', 4, 6)])
        );
        assert_eq!(decode_string_content(r"\101", "A", false), Some(vec![('A', 0, 4)]));
        assert_eq!(decode_string_content("a\\\nb", "ab", false), Some(vec![('a', 0, 1), ('b', 3, 4)]));
        assert_eq!(decode_string_content(r"\9", r"\9", false), Some(vec![('\\', 0, 1), ('9', 1, 2)]));
        assert_eq!(decode_string_content(r"\n", r"\n", true), Some(vec![('\\', 0, 1), ('n', 1, 2)]));

        // out of range, malformed or not matching the decoded value
        assert_eq!(decode_string_content(r"\U00110000", "", false), None);
        assert_eq!(decode_string_content(r"\u0041", "B", false), None);
        assert_eq!(decode_string_content(r"\N{LATIN CAPITAL LETTER A", "A", false), None);
        assert_eq!(decode_string_content(r"\N{}", "", false), None);
        assert_eq!(decode_string_content(r"\x4", "", false), None);
        assert_eq!(decode_string_content("abc", "ab", false), None);
    }

    #[test]
    fn test_parse_annotation_string_unicode_escapes() {
        let code = r#""list[\N{LATIN CAPITAL LETTER I}tem]""#;
        let parsed = parse_annotation(code);
        assert_eq!(
            names_in_file(code, &parsed.expr),
            expected_names(&[("list", "list"), ("Item", r"\N{LATIN CAPITAL LETTER I}tem")])
        );

        let code = r#""list[\u0049tem]""#;
        let parsed = parse_annotation(code);
        assert_eq!(
            names_in_file(code, &parsed.expr),
            expected_names(&[("list", "list"), ("Item", r"\u0049tem")])
        );

        for code in [r#""list['\uD800']""#, r#""list['\U0000D800']""#] {
            let parsed = parse_annotation(code);
            assert_eq!(names_in_file(code, &parsed.expr), expected_names(&[("list", "list")]));
        }
    }

    #[test]
    fn test_parse_annotation_string_escaped_quotes_and_backslashes() {
        let code = r#""'a\\b' + list[\"Item\"]""#;
        let string = parse_string(code);
        let parsed = parse_annotation_string(&string, code).expect("parses");
        assert_eq!(names_in_file(code, &parsed.expr), expected_names(&[("list", "list")]));
        let Expr::BinOp(binop) = &parsed.expr else { panic!("not a binop") };
        let Expr::StringLiteral(literal) = &*binop.left else { panic!("not a string") };
        assert_eq!(&code[literal.range], r#"'a\\b'"#);
        assert_eq!(parsed.nested.len(), 1);
        assert_eq!(&code[parsed.nested[0].literal_range], r#"\"Item\""#);
        assert_eq!(names_in_file(code, &parsed.nested[0].expr), expected_names(&[("Item", "Item")]));
    }

    #[test]
    fn test_parse_annotation_string_concat_non_ascii() {
        let code = r#""list[" "étem]""#;
        let parsed = parse_annotation(code);
        assert_eq!(
            names_in_file(code, &parsed.expr),
            expected_names(&[("list", "list"), ("étem", "étem")])
        );

        let code = r#""list[" "\N{LATIN CAPITAL LETTER I}tem]""#;
        let parsed = parse_annotation(code);
        assert_eq!(
            names_in_file(code, &parsed.expr),
            expected_names(&[("list", "list"), ("Item", r"\N{LATIN CAPITAL LETTER I}tem")])
        );
    }

    #[test]
    fn test_parse_annotation_string_nested_and_flatten() {
        let code = r#""list['Item']""#;
        let string = parse_string(code);
        let parsed = parse_annotation_string(&string, code).expect("parses");
        assert_eq!(names_in_file(code, &parsed.expr), expected_names(&[("list", "list")]));
        assert_eq!(parsed.nested.len(), 1);
        let nested_range = parsed.nested[0].literal_range;
        assert_eq!(&code[nested_range], "'Item'");
        assert_eq!(names_in_file(code, &parsed.nested[0].expr), expected_names(&[("Item", "Item")]));
        let mut flat = vec![];
        parsed.flatten(&mut flat);
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[0].0, string.range());
        assert_eq!(flat[1].0, nested_range);
    }

    #[test]
    fn test_parse_annotation_string_parses_all_nested_string_literals() {
        // Nested string literals are parsed whatever the spelling of the subscript: PythonScopes decides whether
        // `Literal`, `Annotated` (or an alias/shadow of them) makes them annotations.
        for (code, expected) in [
            (r#""Literal['Item']""#, 1),
            (r#""typing.Literal['Item']""#, 1),
            (r#""Annotated['Item', 'meta']""#, 2),
            (r#""typing.Annotated[list['Item'], 'meta']""#, 2),
            (r#""Annotated['Item', list['meta']]""#, 2),
            (r#""list['Item']""#, 1),
        ] {
            let parsed = parse_annotation(code);
            assert_eq!(parsed.nested.len(), expected, "{code}");
        }
        let code = r#""Annotated['Item', 'meta']""#;
        let parsed = parse_annotation(code);
        assert_eq!(&code[parsed.nested[0].literal_range], "'Item'");
        assert_eq!(names_in_file(code, &parsed.nested[0].expr), expected_names(&[("Item", "Item")]));
        assert_eq!(&code[parsed.nested[1].literal_range], "'meta'");
        assert_eq!(names_in_file(code, &parsed.nested[1].expr), expected_names(&[("meta", "meta")]));
    }

    #[test]
    fn test_range_relocator_moves_every_nested_range() {
        let value = "[lambda x=1: [b'ab' for y in x], f'{x:>{w}}', b'cd', dict(k=1)]";
        let mut expr = ruff_python_parser::parse_expression(value).unwrap().into_expr();
        let before = all_ranges(&expr);
        let shift = 100u32;
        let length = value.len() as u32;
        let map = AnnotationMap {
            starts: (0..length).map(|index| shift + index).collect(),
            ends: (0..length).map(|index| shift + index + 1).collect(),
            tail: shift + length,
        };
        RangeRelocator(&map).visit_expr(&mut expr);
        let after = all_ranges(&expr);
        assert_eq!(after.len(), before.len());
        let shift = TextSize::new(shift);
        for (before, after) in before.into_iter().zip(after) {
            assert_eq!(after, TextRange::new(before.start() + shift, before.end() + shift));
        }
    }

    #[test]
    fn test_type_params_scope_in_type_alias() {
        let code = "type Alias[T] = \"list[T]\"\n";
        let suite = ruff_python_parser::parse_module(code).unwrap().into_suite();
        let stmts = suite.as_slice();
        let end = TextSize::new(code.trim_end().len() as u32);
        let t_in_params = code.find("T]").unwrap();
        assert_eq!(AstUtils::type_params_scope_at(stmts, TextSize::new(t_in_params as u32)), Some((end, vec!["T"])));
        let t_in_value = code.rfind('T').unwrap();
        assert_eq!(AstUtils::type_params_scope_at(stmts, TextSize::new(t_in_value as u32)), Some((end, vec!["T"])));
        let alias_name = code.find("Alias").unwrap();
        assert_eq!(AstUtils::type_params_scope_at(stmts, TextSize::new(alias_name as u32)), None);

        let code = "type Alias[T] = list[T]\n";
        let suite = ruff_python_parser::parse_module(code).unwrap().into_suite();
        let stmts = suite.as_slice();
        let end = TextSize::new(code.trim_end().len() as u32);
        let t_in_value = code.rfind('T').unwrap();
        assert_eq!(AstUtils::type_params_scope_at(stmts, TextSize::new(t_in_value as u32)), Some((end, vec!["T"])));

        let code = "def f():\n    if True:\n        type Alias[T] = \"list[T]\"\n";
        let suite = ruff_python_parser::parse_module(code).unwrap().into_suite();
        let stmts = suite.as_slice();
        let end = TextSize::new(code.trim_end().len() as u32);
        let t_in_value = code.rfind('T').unwrap();
        assert_eq!(AstUtils::type_params_scope_at(stmts, TextSize::new(t_in_value as u32)), Some((end, vec!["T"])));
    }
}
