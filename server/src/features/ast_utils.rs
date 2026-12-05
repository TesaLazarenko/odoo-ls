use crate::constants::{BuildSteps, SymType};
use crate::core::build_scheduler::BuildScheduler;
use crate::core::evaluation::{AnalyzeAstResult, Evaluation, ExprOrIdent};
use crate::core::evaluation_context::{Context, ContextKey, ContextValue};
use crate::core::symbols::symbol_keys::{SourceFileKey, SymbolKey};
use crate::core::import_resolver::{resolve_from_stmt, resolve_import_stmt};
use crate::features::node_index_ast::IndexedModule;
use crate::threads::SessionInfo;
use crate::S;
use ruff_python_ast::name::Name;
use ruff_python_ast::visitor::{Visitor, walk_expr, walk_stmt, walk_alias, walk_except_handler, walk_parameter, walk_keyword, walk_pattern_keyword, walk_type_param, walk_pattern};
use ruff_python_ast::{Alias, AtomicNodeIndex, ExceptHandler, Expr, ExprAttribute, ExprCall, ExprStringLiteral, ExprSubscript, Identifier, Keyword, Parameter, Pattern, PatternKeyword, Stmt, StringLiteral, TypeParam};
use ruff_text_size::{Ranged, TextRange, TextSize};
use tracing::warn;

pub struct AstUtils {}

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
        if matches!(expr, ExprOrIdent::Expr(Expr::StringLiteral(_)))
            && let Some(annotation) = Self::string_annotation_at(session, py_ast, file_symbol, offset) {
                let mut visitor = ExprFinderVisitor { offset: TextSize::new(offset), expr: None, string_ctx: None };
                visitor.visit_expr(&annotation);
                if let Some(found) = visitor.expr {
                    // a type parameter of the `def` or `class` the annotation is of
                    if let Some((end, names)) = Self::type_params_scope_at(py_ast.get_stmts(), TextSize::new(offset))
                        && Self::root_name(&found).is_some_and(|root| names.contains(&root)) {
                            let scope = session.st().get_scope_symbol(file_symbol, offset, true);
                            let (result, range) = Self::get_symbol_in(session, file_symbol, scope, &found, end);
                            return (result, range, None, None);
                        }
                    // evaluated late: it sees the whole file
                    let (result, range) = Self::get_symbol_from_expr_at(session, file_symbol, &found, offset, TextSize::new(u32::MAX));
                    // otherwise the string may be a model (`order: 'sale.order'`)
                    if result.evaluations.iter().any(|evaluation| evaluation.symbol.get_symbol_ptr().upgrade_weak(session.st()).is_some()) {
                        return (result, range, None, None);
                    }
                }
            }
        // `def f[T](x: T) -> T`, `class C[T](Base[T])`: the type parameters are seen by the annotations and bases, that
        // see the other names where the `def` or the `class` is
        if let Some((end, names)) = Self::type_params_scope_at(py_ast.get_stmts(), TextSize::new(offset))
            && Self::root_name(&expr).is_some_and(|root| names.contains(&root)) {
                let scope = session.st().get_scope_symbol(file_symbol, offset, true);
                let (result, range) = Self::get_symbol_in(session, file_symbol, scope, &expr, end);
                return (result, range, Some(expr), string_ctx);
            }
        // the value of `type X = ...` is evaluated when it is used: it sees the names of the whole scope, X too, and
        // the type parameters of the statement
        if let Some((end, names)) = Self::type_alias_at(py_ast.get_stmts(), TextSize::new(offset)) {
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
        let stmt = stmts.iter().find(|stmt| stmt.range().contains_inclusive(offset))?;
        let bodies: Vec<&[Stmt]> = match stmt {
            Stmt::TypeAlias(alias) => {
                let in_params = alias.type_params.as_deref().is_some_and(|params| params.range.contains_inclusive(offset));
                return (in_params || alias.value.range().contains_inclusive(offset))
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
    /// annotations of their `def` or the bases of their `class`. Not the defaults nor the decorators, evaluated outside.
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
                && ident.clone().range().contains(self.offset) {
                    self.expr = Some(ExprOrIdent::Ident(ident));
                }
        } else {
            walk_except_handler(self, except_handler);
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

        if self.expr.is_none() {
            if let Some(ref ident) = keyword.arg
                && ident.range().contains(self.offset) {
                    self.expr = Some(ExprOrIdent::Ident(ident));
                }
        } else {
            walk_keyword(self, keyword)
        }
    }

    fn visit_pattern_keyword(&mut self, pattern_keyword: &'a PatternKeyword) {
        walk_pattern_keyword(self, pattern_keyword);

        if self.expr.is_none() && pattern_keyword.clone().attr.range().contains(self.offset) {
            self.expr = Some(ExprOrIdent::Ident(&pattern_keyword.attr));
        } else {
            walk_pattern_keyword(self, pattern_keyword);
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
    use super::AstUtils;
    use ruff_python_ast::{Expr, ExprStringLiteral, Identifier};
    use ruff_text_size::{TextRange, TextSize};

    fn parse_string(code: &str) -> ExprStringLiteral {
        match ruff_python_parser::parse_expression(code).unwrap().into_expr() {
            Expr::StringLiteral(string) => string,
            other => panic!("not a string: {other:?}"),
        }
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
}
