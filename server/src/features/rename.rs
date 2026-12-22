//! `textDocument/prepareRename` and `textDocument/rename`: a symbol of the workspace (function,
//! class, variable, field, model name) renamed with all its references, in Python, XML, CSV and gettext catalogues.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use lsp_types::{
    Location, MessageType, PrepareRenameResponse, Range, RenameParams, TextDocumentPositionParams, TextEdit, Uri,
    WorkspaceEdit,
};

use crate::constants::{OYarn, SymType};
use crate::core::entry_point::EntryPointType;
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr};
use crate::core::file_mgr::{
    FileInfoKey, FileMgr, offset_to_position_with_line_index, position_to_offset_with_line_index,
};
use crate::core::odoo::SyncOdoo;
use crate::core::symbols::ModuleSymbol;
use crate::core::symbols::storage::SymbolTable;
use crate::core::symbols::storage::function_symbol::ArgumentType;
use crate::core::symbols::symbol_keys::{ClassKey, ModuleKey, SourceFileKey, SymbolKey, VariableKey};
use crate::features::ast_utils::AstUtils;
use crate::features::features_utils::{DEFAULT_PREFIX, default_field};
use crate::features::goto_utils::GotoSourceType;
use crate::features::hierarchy::HierarchyFeature;
use crate::features::lsp_requests::opened_file;
use crate::features::po_navigation::PoNavigation;
use crate::features::python_scopes::{NameKind, Occurrence, PythonScopes, ScopeKind};
use crate::features::references::ReferenceFeature;
use crate::features::xml_ast_utils::XmlAstUtils;
use crate::oyarn;
use crate::threads::SessionInfo;
use crate::utils::{csv_model_name, is_name_char, word_around, word_indices};
use ruff_python_ast::str_prefix::StringLiteralPrefix;
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Expr, ExprStringLiteral, ModModule, Pattern, Stmt};
use ruff_python_parser::Parsed;
use ruff_python_stdlib::identifiers::is_identifier;
use ruff_python_stdlib::keyword::is_keyword;
use ruff_source_file::{LineIndex, PositionEncoding};
use ruff_text_size::{Ranged, TextRange, TextSize};

pub struct RenameFeature;

/// What is renamed: the name as it is spelled, and whether it is a model name (dots allowed).
struct Target {
    name: String,
    range: Range,
    /// The name at the position asked for, when it is a keyword argument.
    keyword: Option<Range>,
    model: bool,
    /// A class: the names of its models, which are not its name (`class note`, `_name = 'note.note'`).
    class_models: Option<Vec<String>>,
    /// A name of a function: the scope that binds it.
    local: Option<usize>,
    xml_id: bool,
    /// The name an import gives (`as name`): none of the symbols has it.
    alias: bool,
    /// Where what is renamed is: the position asked for, or the parameter that a keyword argument names.
    position: TextDocumentPositionParams,
    /// A name of the file, in a function that binds it (`global`): where the file does.
    declared_at: Option<lsp_types::Position>,
}

/// A name that a call (`f(name=1)`) or a class pattern (`case A(name=1)`) gives to what `callee` is.
struct KeywordName {
    callee: Expr,
    /// the first argument of the call
    first: Option<Expr>,
    range: TextRange,
    pattern: bool,
    /// of a class statement (`class A(Base, name=1)`): given to `__init_subclass__` of the base `callee`
    class: bool,
}

/// Where a keyword name is looked for.
#[derive(Clone, Copy)]
struct KeywordKinds {
    calls: bool,
    patterns: bool,
}

/// The keyword names `name` of a file.
struct KeywordNames<'n> {
    name: &'n str,
    kinds: KeywordKinds,
    found: Vec<KeywordName>,
}

impl<'a> Visitor<'a> for KeywordNames<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if let Stmt::ClassDef(def) = stmt
            && self.kinds.calls
            && let Some(arguments) = def.arguments.as_ref()
        {
            for arg in arguments
                .keywords
                .iter()
                .filter_map(|keyword| keyword.arg.as_ref())
                .filter(|arg| arg.id == self.name)
            {
                for base in arguments.args.iter() {
                    self.found.push(KeywordName {
                        callee: base.clone(),
                        first: None,
                        range: arg.range(),
                        pattern: false,
                        class: true,
                    });
                }
            }
        }
        visitor::walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Call(call) = expr
            && self.kinds.calls
        {
            for arg in call
                .arguments
                .keywords
                .iter()
                .filter_map(|keyword| keyword.arg.as_ref())
                .filter(|arg| arg.id == self.name)
            {
                self.found.push(KeywordName {
                    callee: call.func.as_ref().clone(),
                    first: call.arguments.args.first().cloned(),
                    range: arg.range(),
                    pattern: false,
                    class: false,
                });
            }
        }
        visitor::walk_expr(self, expr);
    }

    fn visit_pattern(&mut self, pattern: &'a Pattern) {
        if let Pattern::MatchClass(class) = pattern
            && self.kinds.patterns
        {
            for keyword in class
                .arguments
                .keywords
                .iter()
                .filter(|keyword| keyword.attr.id == self.name)
            {
                self.found.push(KeywordName {
                    callee: class.cls.as_ref().clone(),
                    first: None,
                    range: keyword.attr.range(),
                    pattern: true,
                    class: false,
                });
            }
        }
        visitor::walk_pattern(self, pattern);
    }
}

/// A text with the index of its lines.
struct IndexedText {
    text: String,
    index: LineIndex,
}

impl IndexedText {
    fn of(text: String) -> Self {
        let index = LineIndex::from_source_text(&text);
        Self { text, index }
    }

    fn offset(&self, position: lsp_types::Position, encoding: PositionEncoding) -> TextSize {
        TextSize::new(position_to_offset_with_line_index(
            &self.index,
            &self.text,
            position.line,
            position.character,
            encoding,
        ) as u32)
    }

    fn range(&self, range: TextRange, encoding: PositionEncoding) -> Range {
        Range {
            start: offset_to_position_with_line_index(&self.index, &self.text, range.start().to_usize(), encoding),
            end: offset_to_position_with_line_index(&self.index, &self.text, range.end().to_usize(), encoding),
        }
    }
}

/// One part of an implicitly concatenated string literal, with the range of its content (no prefix or quotes).
#[derive(Clone)]
struct StringPart {
    /// the literal part, with its prefix and quotes
    range: TextRange,
    content: TextRange,
}

/// A string literal expression of a Python file, decoded and mapped back to the text: for each byte of
/// `value`, `starts`/`ends` hold the span in the file it is written at (an escape maps its whole span).
#[derive(Clone)]
struct DecodedString {
    range: TextRange,
    literal: ExprStringLiteral,
    value: String,
    parts: Vec<StringPart>,
    starts: Vec<u32>,
    ends: Vec<u32>,
}

impl DecodedString {
    fn new(literal: &ExprStringLiteral, text: &str) -> Self {
        let value = literal.value.to_str().to_string();
        let mut parts = Vec::with_capacity(literal.value.as_slice().len());
        let mut starts = Vec::new();
        let mut ends = Vec::new();
        let mut mapped = true;
        for part in literal.value.as_slice() {
            let range = part.range;
            let content = part.content_range();
            parts.push(StringPart { range, content });
            if !mapped {
                continue;
            }
            let Some(raw) = text.get(content.start().to_usize()..content.end().to_usize()) else {
                mapped = false;
                continue;
            };
            let decoded = part.as_str();
            if raw == decoded {
                for index in 0..decoded.len() {
                    let at = content.start().to_u32() + index as u32;
                    starts.push(at);
                    ends.push(at + 1);
                }
                continue;
            }
            let raw_string = matches!(part.flags.prefix(), StringLiteralPrefix::Raw { .. });
            let Some(pieces) = decode_string_content(raw, decoded, raw_string) else {
                mapped = false;
                continue;
            };
            for (ch, raw_start, raw_end) in pieces {
                let start = content.start().to_u32() + raw_start as u32;
                let end = content.start().to_u32() + raw_end as u32;
                for _ in 0..ch.len_utf8() {
                    starts.push(start);
                    ends.push(end.max(start));
                }
            }
        }
        if mapped && (starts.len() != value.len() || ends.len() != value.len()) {
            mapped = false;
        }
        if !mapped {
            starts.clear();
            ends.clear();
        }
        Self {
            range: literal.range(),
            literal: literal.clone(),
            value,
            parts,
            starts,
            ends,
        }
    }

    fn mapped(&self) -> bool {
        self.starts.len() == self.value.len() && !self.starts.is_empty()
    }

    /// The decoded byte range whose source spans lie in `raw`, when no decoded byte is only partly inside it.
    fn decoded_range_for_raw(&self, raw: TextRange) -> Option<(usize, usize)> {
        if !self.mapped() {
            return None;
        }
        let mut first = None;
        let mut last = 0usize;
        for index in 0..self.starts.len() {
            let start = TextSize::new(self.starts[index]);
            let end = TextSize::new(self.ends[index]);
            let overlaps = raw.start() < end && start < raw.end();
            let within = start >= raw.start() && end <= raw.end();
            if overlaps && !within {
                return None;
            }
            if within && start < end {
                if first.is_none() {
                    first = Some(index);
                }
                last = index;
            }
        }
        first.map(|first| (first, last + 1))
    }

    /// The range in the file of the decoded bytes `start..end`: from the first to the last, also across parts.
    fn raw_span(&self, start: usize, end: usize) -> Option<TextRange> {
        if !self.mapped() || start >= end || end > self.starts.len() {
            return None;
        }
        Some(TextRange::new(
            TextSize::new(self.starts[start]),
            TextSize::new(self.ends[end - 1]),
        ))
    }

    /// Whether the cursor offset is on the decoded bytes `start..end` or at the end of the name, and not on a
    /// separator, quote or comment between implicit string parts.
    fn decoded_cursor_valid(&self, start: usize, end: usize, raw: TextRange, offset: usize) -> bool {
        if !self.mapped() {
            return offset >= raw.start().to_usize() && offset <= raw.end().to_usize();
        }
        if offset == raw.end().to_usize() {
            return true;
        }
        for index in start..end.min(self.starts.len()) {
            let span_start = self.starts[index] as usize;
            let span_end = self.ends[index] as usize;
            if offset >= span_start && offset < span_end {
                return true;
            }
        }
        false
    }

    /// Whether the cursor is on a content byte of the literal (or at the end of its last part, before the closing
    /// quote), and not on a quote, prefix, comment or separator between its parts.
    fn content_cursor_allowed(&self, offset: usize) -> bool {
        if self.parts.last().is_some_and(|part| offset == part.content.end().to_usize()) {
            return true;
        }
        self.parts.iter().any(|part| {
            offset >= part.content.start().to_usize() && offset < part.content.end().to_usize()
        })
    }
}

fn contains_query_range(range: TextRange, query: TextRange) -> bool {
    range.start() <= query.start() && query.end() <= range.end()
}

struct StringIndex {
    strings: Vec<DecodedString>,
}

impl StringIndex {
    fn build(stmts: &[Stmt], text: &str) -> Self {
        struct Collect<'a> {
            text: &'a str,
            strings: Vec<DecodedString>,
        }
        impl<'a> Visitor<'a> for Collect<'_> {
            fn visit_expr(&mut self, expr: &'a Expr) {
                if let Expr::StringLiteral(string) = expr {
                    self.strings.push(DecodedString::new(string, self.text));
                }
                visitor::walk_expr(self, expr);
            }
        }
        let mut collect = Collect { text, strings: vec![] };
        for stmt in stmts {
            collect.visit_stmt(stmt);
        }
        Self { strings: collect.strings }
    }

    /// Decodes only the innermost string literal whose range contains `query` (its boundaries included). Used
    /// by `target` where only the literal under the cursor matters, without decoding every string of the file.
    fn at<'s>(stmts: &'s [Stmt], text: &str, query: TextRange) -> Option<Self> {
        struct Find<'a> {
            query: TextRange,
            found: Option<&'a ExprStringLiteral>,
        }
        impl<'a> Visitor<'a> for Find<'a> {
            fn visit_stmt(&mut self, stmt: &'a Stmt) {
                if contains_query_range(stmt.range(), self.query) {
                    visitor::walk_stmt(self, stmt);
                }
            }
            fn visit_expr(&mut self, expr: &'a Expr) {
                if !contains_query_range(expr.range(), self.query) {
                    return;
                }
                if let Expr::StringLiteral(string) = expr
                    && self
                        .found
                        .is_none_or(|found| string.range().len() < found.range().len())
                {
                    self.found = Some(string);
                }
                visitor::walk_expr(self, expr);
            }
        }
        let mut find: Find<'s> = Find { query, found: None };
        for stmt in stmts {
            find.visit_stmt(stmt);
        }
        let string = find.found?;
        Some(Self { strings: vec![DecodedString::new(string, text)] })
    }

    fn containing_range(&self, range: TextRange) -> Option<&DecodedString> {
        self.strings
            .iter()
            .filter(|string| string.range.start() <= range.start() && range.end() <= string.range.end())
            .min_by_key(|string| string.range.len().to_usize())
    }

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

fn push_mapped(
    pieces: &mut Vec<(char, usize, usize)>,
    decoded: &str,
    at: &mut usize,
    character: char,
    start: usize,
    end: usize,
) -> Option<()> {
    let actual = decoded.get(*at..)?.chars().next()?;
    if actual != character {
        return None;
    }
    *at += actual.len_utf8();
    pieces.push((character, start, end));
    Some(())
}

/// The characters of the raw content of a string literal part and their spans in it, checked against its decoded
/// value. `None` when escapes do not align with `decoded` or are malformed.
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

/// A Python file a rename edits.
struct EditedFile {
    content: IndexedText,
    scopes: PythonScopes,
    parsed: Parsed<ModModule>,
    strings: OnceLock<StringIndex>,
    /// the scopes whose name is the renamed one
    roots: HashSet<usize>,
    /// the imports (`from m import name`) of what is renamed
    imports: HashSet<TextSize>,
}

impl EditedFile {
    fn of(text: String) -> Self {
        let content = IndexedText::of(text);
        let parsed = ruff_python_parser::parse_unchecked_source(
            &content.text,
            ruff_python_ast::PySourceType::Python,
        );
        let scopes = PythonScopes::new(&parsed.syntax().body, &content.text);
        Self {
            content,
            scopes,
            parsed,
            strings: OnceLock::new(),
            roots: HashSet::new(),
            imports: HashSet::new(),
        }
    }

    fn strings(&self) -> &StringIndex {
        let parsed = &self.parsed;
        let text = self.content.text.as_str();
        self.strings
            .get_or_init(|| StringIndex::build(&parsed.syntax().body, text))
    }

    /// The written annotations and type parameter bounds/defaults of the file, where the names are evaluated
    /// lazily (`from __future__ import annotations`, PEP 649/695) and not where they are written. An occurrence
    /// there is edited only when the references of the target have it: a name bound by the enclosing scope
    /// statically may be another one when the annotation is evaluated.
    fn annotation_ranges(&self) -> Vec<TextRange> {
        struct Collect(Vec<TextRange>);
        impl Collect {
            fn type_params(&mut self, params: Option<&ruff_python_ast::TypeParams>) {
                for param in params.into_iter().flat_map(|params| params.type_params.iter()) {
                    let exprs: [Option<&Expr>; 2] = match param {
                        ruff_python_ast::TypeParam::TypeVar(param) => {
                            [param.bound.as_deref(), param.default.as_deref()]
                        }
                        ruff_python_ast::TypeParam::ParamSpec(param) => [None, param.default.as_deref()],
                        ruff_python_ast::TypeParam::TypeVarTuple(param) => [None, param.default.as_deref()],
                    };
                    for expr in exprs.into_iter().flatten() {
                        self.0.push(expr.range());
                    }
                }
            }
        }
        impl<'a> Visitor<'a> for Collect {
            fn visit_stmt(&mut self, stmt: &'a Stmt) {
                match stmt {
                    Stmt::FunctionDef(def) => {
                        for parameter in def.parameters.iter() {
                            if let Some(annotation) = parameter.annotation() {
                                self.0.push(annotation.range());
                            }
                        }
                        if let Some(returns) = def.returns.as_ref() {
                            self.0.push(returns.range());
                        }
                        self.type_params(def.type_params.as_deref());
                    }
                    Stmt::ClassDef(def) => self.type_params(def.type_params.as_deref()),
                    Stmt::AnnAssign(assign) => self.0.push(assign.annotation.range()),
                    Stmt::TypeAlias(alias) => {
                        self.type_params(alias.type_params.as_deref());
                        self.0.push(alias.value.range());
                    }
                    _ => {},
                }
                visitor::walk_stmt(self, stmt);
            }
        }
        let mut collect = Collect(vec![]);
        for stmt in self.parsed.syntax().body.iter() {
            collect.visit_stmt(stmt);
        }
        collect.0
    }
}

impl std::ops::Deref for EditedFile {
    type Target = IndexedText;

    fn deref(&self) -> &IndexedText {
        &self.content
    }
}

/// A text that edits of data files and model strings are read from, with the AST and string literals of a Python
/// file parsed once when a string is first decoded.
struct CachedText {
    indexed: IndexedText,
    parsed: OnceLock<Parsed<ModModule>>,
    strings: OnceLock<StringIndex>,
}

impl CachedText {
    fn of(text: String) -> Self {
        Self { indexed: IndexedText::of(text), parsed: OnceLock::new(), strings: OnceLock::new() }
    }

    fn parsed(&self) -> &Parsed<ModModule> {
        let text = self.indexed.text.as_str();
        self.parsed
            .get_or_init(|| ruff_python_parser::parse_unchecked_source(text, ruff_python_ast::PySourceType::Python))
    }

    fn strings(&self) -> &StringIndex {
        let parsed = self.parsed();
        let text = self.indexed.text.as_str();
        self.strings
            .get_or_init(|| StringIndex::build(&parsed.syntax().body, text))
    }
}

impl std::ops::Deref for CachedText {
    type Target = IndexedText;

    fn deref(&self) -> &IndexedText {
        &self.indexed
    }
}

/// The edits of a rename, per file.
#[derive(Default)]
struct Edits {
    changes: HashMap<Uri, Vec<TextEdit>>,
    /// the texts of the files that references are replaced in, `None` for one that cannot be read
    texts: HashMap<Uri, Option<CachedText>>,
    /// an edit cannot be made: nothing is renamed
    refused: bool,
}

impl Edits {
    fn add(&mut self, uri: &Uri, range: Range, new_text: String) {
        let edits = self.changes.entry(uri.clone()).or_default();
        if !edits.iter().any(|edit| edit.range == range) {
            edits.push(TextEdit { range, new_text });
        }
    }
}

impl RenameFeature {
    pub fn prepare(session: &mut SessionInfo, params: TextDocumentPositionParams) -> Option<PrepareRenameResponse> {
        let target = Self::target(session, &params)?;
        Some(PrepareRenameResponse::RangeWithPlaceholder {
            range: target.keyword.unwrap_or(target.range),
            placeholder: target.name,
        })
    }

    pub fn rename(session: &mut SessionInfo, params: RenameParams) -> Option<WorkspaceEdit> {
        let target = Self::target(session, &params.text_document_position)?;
        let position = &target.position;
        if !Self::is_valid_new_name(&params.new_name, target.model, target.xml_id) {
            return None;
        }
        if let Some(scope) = target.local {
            return Self::rename_local(session, &target, scope, &params.new_name);
        }
        let encoding = session.sync_odoo.encoding;
        let file = opened_file(session, &position.text_document.uri)?;
        let file_symbol = file.symbol_or_loader(session)?;
        let (mut locations, mut declarations) = ReferenceFeature::get_references_of_members(
            session,
            file_symbol,
            file.info,
            position.position.line,
            position.position.character,
            &Self::is_editable,
        )?;
        // what a function binds with `global` is that of the file
        if let Some(declared) = target.declared_at {
            let (others, other_declarations) = ReferenceFeature::get_references_of_members(
                session,
                file_symbol,
                file.info,
                declared.line,
                declared.character,
                &Self::is_editable,
            )?;
            locations.extend(others);
            declarations.extend(other_declarations);
        }
        // the type parameters of a `type` statement are names of the statement only, not of the scope that holds them
        fn is_type_param(session: &SessionInfo, declaration: &SymbolKey) -> bool {
            matches!(declaration, SymbolKey::Variable(variable) if session.st()[*variable].is_type_param)
        }
        if declarations
            .iter()
            .any(|declaration| !is_type_param(session, declaration))
        {
            declarations.retain(|declaration| !is_type_param(session, declaration));
        }
        // the declarations: their name only, not another word of their body
        let mut names: Vec<Location> = vec![];
        let mut wholes: Vec<Location> = vec![];
        // the classes that are no models whose attribute it is: whether a call of theirs names it
        let mut members: Vec<(ClassKey, bool)> = vec![];
        let mut fields: HashSet<SymbolKey> = HashSet::new();
        for declaration in declarations {
            if !matches!(
                declaration,
                SymbolKey::Function(_) | SymbolKey::Class(_) | SymbolKey::Variable(_)
            ) {
                continue;
            }
            if SymbolTable::is_field(session, declaration) {
                fields.insert(declaration);
            }
            if let Some(class) = Self::class_of_attribute(session, declaration)
                && session.st()[class]._model.is_none()
            {
                // one of its declarations is enough (`x: int` of a dataclass, assigned again by `__post_init__`)
                let calls = Self::is_constructor_parameter(session, class, declaration);
                match members.iter_mut().find(|(other, _)| *other == class) {
                    Some((_, known)) => *known |= calls,
                    None => members.push((class, calls)),
                }
            }
            if let Some((uri, whole, name)) = HierarchyFeature::location(session, declaration) {
                wholes.push(Location {
                    uri: uri.clone(),
                    range: whole,
                });
                if !target.model {
                    names.push(Location { uri, range: name });
                }
            }
        }
        let references: HashSet<(Uri, u32, u32)> = locations
            .iter()
            .map(|location| {
                (
                    location.uri.clone(),
                    location.range.start.line,
                    location.range.start.character,
                )
            })
            .collect();
        // a string spelled as the model, that is not its name
        if target.model
            && Self::is_python_source(&FileMgr::uri2pathname(position.text_document.uri.as_str()))
            && !locations.iter().any(|location| {
                location.uri == position.text_document.uri
                    && !wholes.contains(location)
                    && location.range.start <= target.range.start
                    && target.range.end <= location.range.end
            })
        {
            return None;
        }
        let from_cursor = Location {
            uri: position.text_document.uri.clone(),
            range: target.range,
        };
        let locations: Vec<Location> = locations
            .into_iter()
            .filter(|location| target.model || !wholes.contains(location) || names.contains(location))
            .chain(names.iter().cloned())
            .chain(std::iter::once(from_cursor.clone()))
            .collect();
        // the same alias given by the imports of other files (`from m import Order as O` in each) is a name of theirs
        let locations: Vec<Location> = match target.alias {
            true => {
                let origins = Self::alias_origins_at(session, &from_cursor, &target.name);
                locations
                    .into_iter()
                    .filter(|location| {
                        *location == from_cursor || origins.is_empty() || {
                            let at = Self::alias_origins_at(session, location, &target.name);
                            at.is_empty() || !at.is_disjoint(&origins)
                        }
                    })
                    .collect()
            }
            false => locations,
        };
        // an alias imported in a class body and bound again there (`cal = staticmethod(cal)`): `self.cal` and `K.cal`
        // read the new binding of the class, renamed with it
        let mut locations = locations;
        let mut python: HashMap<Uri, EditedFile> = HashMap::new();
        if target.alias {
            Self::read_python(session, &mut python, &locations);
            let mut rebound = vec![];
            let mut classes = HashSet::new();
            for location in locations.iter() {
                let Some(edited) = python.get(&location.uri) else {
                    continue;
                };
                let range = TextRange::new(
                    edited.offset(location.range.start, encoding),
                    edited.offset(location.range.end, encoding),
                );
                // only an import of the class body gives it the alias
                let imports = edited
                    .scopes
                    .aliases(&target.name)
                    .any(|(alias, _)| range.contains_range(alias))
                    || edited.scopes.at(range.start()).is_some_and(|occurrence| {
                        occurrence.name == target.name && occurrence.kind.is_unaliased_import()
                    });
                if !imports {
                    continue;
                }
                let path = FileMgr::uri2pathname(location.uri.as_str());
                let Some(file) = SyncOdoo::get_symbol_of_opened_file(session, std::path::Path::new(&path)) else {
                    continue;
                };
                let Some(info) = session.file_mgr().get_file_info(&path) else {
                    continue;
                };
                let SymbolKey::Class(class) = session.st().get_scope_symbol(file, range.start().to_u32(), false) else {
                    continue;
                };
                if !classes.insert(class) {
                    continue;
                }
                let st = session.st();
                let variables: Vec<VariableKey> = st
                    .iter_symbols(class.into())
                    .find(|(name, _)| name.as_str() == target.name)
                    .map(|(_, sections)| {
                        sections
                            .values()
                            .flatten()
                            .filter_map(|symbol| match symbol {
                                SymbolKey::Variable(variable) if !st[*variable].is_import_variable => Some(*variable),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for variable in variables {
                    let at = session.file_mgr()[info]
                        .offset_to_position(session.st()[variable].range.start().to_u32(), encoding);
                    rebound.push((file, info, at));
                }
            }
            for (file, info, at) in rebound {
                if let Some((found, _)) = ReferenceFeature::get_references_of_members(
                    session,
                    file,
                    info,
                    at.line,
                    at.character,
                    &Self::is_editable,
                ) {
                    locations.extend(
                        found
                            .into_iter()
                            .filter(|location| !locations.contains(location))
                            .collect::<Vec<_>>(),
                    );
                }
            }
        }
        let mut edits = Edits::default();
        if !target.model {
            Self::read_python(session, &mut python, &locations);
            // the scopes that declare or import it, and that of the name under the cursor
            for location in locations.iter() {
                let Some(file) = python.get_mut(&location.uri) else {
                    continue;
                };
                let start = file.offset(location.range.start, encoding);
                let Some(occurrence) = file.scopes.at(start) else {
                    continue;
                };
                if occurrence.name != target.name {
                    continue;
                }
                // a function or a class of a branch that is not read: what has its name elsewhere is another one
                if *location == from_cursor
                    && file.scopes.body_of(occurrence.range).is_some()
                    && !names.contains(location)
                {
                    return None;
                }
                let import = occurrence.kind.is_unaliased_import();
                let referenced = references.contains(&(
                    location.uri.clone(),
                    location.range.start.line,
                    location.range.start.character,
                ));
                let root = file.scopes.binding(occurrence).filter(|&scope| {
                    import && referenced
                        || *location == from_cursor && !file.scopes.is_read_in_class(occurrence)
                        || names.contains(location)
                        || referenced && file.scopes.may_be_star_imported(scope, &target.name)
                });
                if import && referenced {
                    file.imports.insert(start);
                }
                file.roots.extend(root);
            }
            // the imports that give it the name
            if target.alias {
                for location in locations.iter() {
                    let Some(file) = python.get_mut(&location.uri) else {
                        continue;
                    };
                    let range = TextRange::new(
                        file.offset(location.range.start, encoding),
                        file.offset(location.range.end, encoding),
                    );
                    let roots: Vec<usize> = file
                        .scopes
                        .aliases(&target.name)
                        .filter(|(alias, _)| range.contains_range(*alias))
                        .map(|(_, scope)| scope)
                        .collect();
                    file.roots.extend(roots);
                }
            }
        }
        // the arguments and the patterns that name an attribute of a class
        let members: Vec<(HashSet<SymbolKey>, bool)> = members
            .into_iter()
            .map(|(class, calls)| {
                let classes = std::iter::once(class)
                    .chain(HierarchyFeature::inheriting_member(session, class, &target.name))
                    .map(SymbolKey::from)
                    .collect();
                (classes, calls)
            })
            .collect();
        let renamed: HashSet<SymbolKey> = members
            .iter()
            .flat_map(|(classes, _)| classes.iter().copied())
            .collect();
        for (classes, calls) in members {
            let kinds = KeywordKinds { calls, patterns: true };
            for (uri, range) in Self::keyword_names(session, &classes, &renamed, &target.name, kinds)? {
                if Self::is_editable_file(session, &uri, &position.text_document.uri) {
                    edits.add(&uri, range, params.new_name.clone());
                } else {
                    edits.refused = true;
                }
            }
        }
        let mut location_ranges: HashMap<Uri, Vec<TextRange>> = HashMap::new();
        for location in locations.iter() {
            if let Some(file) = python.get(&location.uri) {
                let range = TextRange::new(
                    file.offset(location.range.start, encoding),
                    file.offset(location.range.end, encoding),
                );
                location_ranges.entry(location.uri.clone()).or_default().push(range);
            }
        }
        for location in locations.iter() {
            match python.get(&location.uri) {
                Some(file) => Self::edit_python(
                    session,
                    &mut edits,
                    &target,
                    file,
                    location,
                    &position.text_document.uri,
                    &params.new_name,
                ),
                None => Self::edit_at(
                    session,
                    &mut edits,
                    &target,
                    location,
                    &target.name,
                    &params.new_name,
                    target.model,
                    &position.text_document.uri,
                ),
            }
        }
        for (uri, file) in python.iter() {
            Self::edit_scopes(
                session,
                &mut edits,
                &target,
                uri,
                file,
                &position.text_document.uri,
                &params.new_name,
                location_ranges.get(uri).map(|ranges| ranges.as_slice()).unwrap_or(&[]),
            );
        }
        // the XML id `model_<name>` Odoo gives the `ir.model` record of a model, in each module
        // declaring or extending it (`ref="model_x"`, `model_id:id` of a CSV, `env.ref`)
        if target.model {
            let old_id = format!("model_{}", target.name.replace('.', "_"));
            let new_id = format!("model_{}", params.new_name.replace('.', "_"));
            for location in Self::model_xml_id_references(session, &target.name, &old_id) {
                Self::edit_at(
                    session,
                    &mut edits,
                    &target,
                    &location,
                    &old_id,
                    &new_id,
                    false,
                    &position.text_document.uri,
                );
            }
        }
        // and those of its fields (`field_<model>__<field>`, `selection__<model>__<field>__<value>`)
        'ids: for (models, old_id, new_id) in Self::generated_ids(session, &target, &fields, &params.new_name) {
            for module in Self::modules_of(session, &models) {
                // the rename is given up below
                if session.sync_odoo.is_request_cancelled() {
                    break 'ids;
                }
                for location in ReferenceFeature::xml_id_references(session, module, &old_id) {
                    Self::edit_at(
                        session,
                        &mut edits,
                        &target,
                        &location,
                        &old_id,
                        &new_id,
                        false,
                        &position.text_document.uri,
                    );
                }
            }
        }
        if !edits.refused {
            Self::edit_catalogues(session, &mut edits, &target, &fields, &params.new_name, &position.text_document.uri);
        }
        if edits.refused {
            return None;
        }
        // of a search that was not finished
        if session.sync_odoo.is_request_cancelled() {
            return None;
        }
        Some(WorkspaceEdit {
            changes: Some(edits.changes),
            document_changes: None,
            change_annotations: None,
        })
    }

    /// Reads into `files` the Python files of the locations.
    fn read_python(session: &SessionInfo, files: &mut HashMap<Uri, EditedFile>, locations: &[Location]) {
        for location in locations {
            let path = FileMgr::uri2pathname(location.uri.as_str());
            if !files.contains_key(&location.uri)
                && Self::is_python_source(&path)
                && let Some(text) = HierarchyFeature::text_of(session, &path)
            {
                files.insert(location.uri.clone(), EditedFile::of(text));
            }
        }
    }

    /// The rename of a name of a function, and, when it is a parameter, of the same parameter of the overrides and of
    /// the arguments of the calls that name it.
    fn rename_local(session: &mut SessionInfo, target: &Target, scope: usize, new_name: &str) -> Option<WorkspaceEdit> {
        let encoding = session.sync_odoo.encoding;
        let uri = &target.position.text_document.uri;
        let file = opened_file(session, uri)?;
        let text = session.file_mgr()[file.info].text_document()?.contents().to_string();
        let mut files = HashMap::from([(uri.clone(), EditedFile::of(text))]);
        let mut scopes = vec![(uri.clone(), scope)];
        let mut callees: HashSet<SymbolKey> = HashSet::new();
        // an override that is not of the workspace keeps the name
        let mut foreign = false;
        let edited = &files[uri];
        let parameter = edited
            .scopes
            .bound_to(scope, &target.name)
            .find(|occurrence| occurrence.kind == NameKind::Parameter { keyword: true })
            .map(|parameter| parameter.range);
        if let Some(owner) = edited.scopes.owner(scope)
            && let Some(parameter) = parameter
        {
            let is_constructor = matches!(
                &edited.text[owner.start().to_usize()..owner.end().to_usize()],
                "__init__" | "__new__"
            );
            let class = edited
                .scopes
                .class_of_method(scope)
                .and_then(|class| edited.scopes.owner(class));
            let owner = edited.range(owner, encoding);
            let class = class.map(|class| edited.range(class, encoding));
            let is_first = edited.scopes.first_parameter(scope) == Some(parameter);
            let file_symbol = file.symbol?;
            // what is declared there: of a branch that is not read, another symbol of the name is not it
            let symbols_at = |session: &mut SessionInfo, range: Range| {
                let found: Vec<SymbolKey> = ReferenceFeature::definition_sources(
                    session,
                    file_symbol,
                    file.info,
                    range.start.line,
                    range.start.character,
                )
                .unwrap_or_default()
                .into_iter()
                .filter_map(|definition| match definition.source {
                    GotoSourceType::SymbolKey(symbol) => Some(symbol),
                    _ => None,
                })
                .collect();
                found
                    .into_iter()
                    .filter(|&symbol| {
                        HierarchyFeature::location(session, symbol)
                            .is_some_and(|(at, _, name)| at == *uri && name == range)
                    })
                    .collect::<Vec<SymbolKey>>()
            };
            for function in symbols_at(session, owner) {
                // the record or the class: no call names it
                if class.is_some()
                    && is_first
                    && matches!(function, SymbolKey::Function(function) if !session.st()[function].is_static)
                {
                    continue;
                }
                callees.insert(function);
                callees.extend(
                    Self::renamed_with(session, function)
                        .into_iter()
                        .filter(|&member| Self::parameter(session, member, &target.name).is_some()),
                );
            }
            for &callee in callees.iter() {
                if !Self::is_editable(session, callee) {
                    foreign = true;
                    continue;
                }
                // the same parameter of the other signatures
                let Some((uri, _, name)) = HierarchyFeature::location(session, callee) else {
                    continue;
                };
                if !files.contains_key(&uri) {
                    let Some(text) = HierarchyFeature::text_of(session, &FileMgr::uri2pathname(uri.as_str())) else {
                        continue;
                    };
                    files.insert(uri.clone(), EditedFile::of(text));
                }
                let file = &files[&uri];
                let name = TextRange::new(file.offset(name.start, encoding), file.offset(name.end, encoding));
                if let Some(scope) = file.scopes.body_of(name)
                    && !scopes.contains(&(uri.clone(), scope))
                {
                    scopes.push((uri, scope));
                }
            }
            if is_constructor && let Some(class) = class {
                for class in symbols_at(session, class) {
                    callees.insert(class);
                    if let SymbolKey::Class(class) = class {
                        callees.extend(
                            HierarchyFeature::inheriting_member(session, class, "__init__")
                                .into_iter()
                                .map(SymbolKey::from),
                        );
                    }
                }
            }
        }
        let mut edits = Edits::default();
        for (uri, scope) in scopes {
            if foreign && uri != target.position.text_document.uri {
                continue;
            }
            let file = &files[&uri];
            for occurrence in file.scopes.bound_to(scope, &target.name) {
                let value = match occurrence.kind {
                    NameKind::ImportFrom | NameKind::Import => format!("{} as {}", target.name, new_name),
                    NameKind::ImportDotted => return None,
                    _ => new_name.to_string(),
                };
                Self::add_span_edits(&mut edits, &uri, file, occurrence.range, &value, encoding);
            }
        }
        let kinds = KeywordKinds {
            calls: true,
            patterns: false,
        };
        let names = Self::keyword_names(session, &callees, &callees, &target.name, kinds)?;
        // what the calls reach is not all renamed
        if foreign && !names.is_empty() {
            return None;
        }
        for (location_uri, range) in names {
            if !Self::is_editable_file(session, &location_uri, uri) {
                return None;
            }
            edits.add(&location_uri, range, new_name.to_string());
        }
        // of a search that was not finished
        if session.sync_odoo.is_request_cancelled() {
            return None;
        }
        Some(WorkspaceEdit {
            changes: Some(edits.changes),
            document_changes: None,
            change_annotations: None,
        })
    }

    /// The file whose import gives the name `alias` that `file` has at its top level, or that the import `variable`
    /// gives: the first of the chain of imports (`from .b import X` of `from .a import X`) that does not import it
    /// again.
    fn alias_origin(
        session: &SessionInfo,
        file: SourceFileKey,
        variable: Option<VariableKey>,
        alias: &str,
    ) -> SourceFileKey {
        let st = session.st();
        let mut file = file;
        let mut variable = variable;
        for _ in 0..32 {
            let import = variable
                .take()
                .map(SymbolKey::Variable)
                .into_iter()
                .chain(st.get_content_symbol(file.into(), alias, u32::MAX).symbols)
                .find(|symbol| matches!(symbol, SymbolKey::Variable(variable) if st[*variable].is_import_variable));
            let imported = import.and_then(|import| ReferenceFeature::imported_by(st, import.unwrap_variable_key()));
            match imported {
                Some(SymbolKey::Variable(variable))
                    if st[variable].is_import_variable && st[variable].name == alias =>
                {
                    match st.get_file(variable.into()) {
                        Some(exporter) if exporter != file => file = exporter,
                        _ => break,
                    }
                }
                _ => break,
            }
        }
        file
    }

    /// The files whose imports give the name `alias` that `variables` (the bindings of a name, in `file`) hold. A
    /// binding that is no import is the file's own name.
    fn alias_origins_of(
        session: &SessionInfo,
        file: SourceFileKey,
        variables: &[SymbolKey],
        alias: &str,
    ) -> HashSet<SourceFileKey> {
        let st = session.st();
        let imports: Vec<VariableKey> = variables
            .iter()
            .filter_map(|&symbol| match symbol {
                SymbolKey::Variable(variable) if st[variable].is_import_variable => Some(variable),
                _ => None,
            })
            .collect();
        match imports.is_empty() {
            true => HashSet::from([file]),
            false => imports
                .into_iter()
                .map(|import| {
                    Self::alias_origin(session, st.get_file(import.into()).unwrap_or(file), Some(import), alias)
                })
                .collect(),
        }
    }

    /// The files whose imports give the alias `name` at `location`: those of the binding the name has there (in a
    /// function, a class body, at the top level), of the import it stands in (`from .b import name as other`), or of
    /// the module or the class before it (`module.name`, `self.name`). Empty when that is not known.
    fn alias_origins_at(session: &mut SessionInfo, location: &Location, name: &str) -> HashSet<SourceFileKey> {
        let path = FileMgr::uri2pathname(location.uri.as_str());
        if !Self::is_python_source(&path) {
            return HashSet::new();
        }
        let Some(file) = SyncOdoo::get_symbol_of_opened_file(session, std::path::Path::new(&path)) else {
            return HashSet::new();
        };
        let Some(info) = session.file_mgr().get_file_info(&path) else {
            return HashSet::new();
        };
        FileMgr::ensure_ast(session, info);
        let encoding = session.sync_odoo.encoding;
        let start = TextSize::new(session.file_mgr()[info].position_to_offset(
            location.range.start.line,
            location.range.start.character,
            encoding,
        ) as u32);
        let end = TextSize::new(session.file_mgr()[info].position_to_offset(
            location.range.end.line,
            location.range.end.character,
            encoding,
        ) as u32);
        let Some(ast) = session.file_mgr()[info].file_info_ast.ast.as_py_ast().cloned() else {
            return HashSet::new();
        };
        /// What stands at the name: the value of an attribute, or the range of an alias of an import (and its name).
        enum At {
            Receiver(Expr),
            Import(TextRange, String),
        }
        /// The name at `start..end`: the location may be of the whole alias (`name as other`). `text`: the file,
        /// for the annotations written as strings (`"module.name"`).
        struct Find<'a> {
            start: TextSize,
            end: TextSize,
            name: &'a str,
            found: Option<At>,
            text: &'a str,
            parsed: HashMap<TextRange, Expr>,
            depth: usize,
        }
        impl<'a> Visitor<'a> for Find<'_> {
            fn visit_stmt(&mut self, stmt: &'a Stmt) {
                if !stmt.range().contains_range(TextRange::new(self.start, self.end)) {
                    return;
                }
                if let Stmt::ImportFrom(import) = stmt {
                    for alias in import.names.iter() {
                        let at = |identifier: &ruff_python_ast::Identifier| {
                            identifier.as_str() == self.name
                                && (identifier.range.start() == self.start || identifier.range.end() == self.end)
                        };
                        let at_name = at(&alias.name);
                        let at_asname = alias.asname.as_ref().is_some_and(at);
                        if at_name || at_asname {
                            let bound = alias.asname.as_ref().unwrap_or(&alias.name).to_string();
                            self.found = Some(At::Import(alias.range, bound));
                        }
                    }
                }
                visitor::walk_stmt(self, stmt);
            }
            fn visit_expr(&mut self, expr: &'a Expr) {
                if let Expr::Attribute(attribute) = expr
                    && attribute.attr.range.end() == self.end
                    && attribute.attr.as_str() == self.name
                {
                    self.found = Some(At::Receiver(attribute.value.as_ref().clone()));
                }
                if let Expr::StringLiteral(string) = expr {
                    let in_range = string.range.contains_range(TextRange::new(self.start, self.end));
                    if self.depth > 0 {
                        if let Some(parsed) = self.parsed.remove(&string.range) {
                            self.depth += 1;
                            self.visit_expr(&parsed);
                            self.depth -= 1;
                        }
                        return;
                    }
                    if in_range
                        && let Some(parsed) = crate::features::ast_utils::parse_annotation_string(string, self.text)
                    {
                        let mut flat = vec![];
                        parsed.flatten(&mut flat);
                        let mut expr = None;
                        for (range, inner) in flat {
                            if range == string.range {
                                expr = Some(inner);
                            } else {
                                self.parsed.insert(range, inner);
                            }
                        }
                        if let Some(parsed) = expr {
                            self.depth += 1;
                            self.visit_expr(&parsed);
                            self.depth -= 1;
                        }
                    }
                }
                visitor::walk_expr(self, expr);
            }
        }
        let found = {
            let text = session.file_mgr()[info]
                .text_document()
                .map_or("", |text| text.contents());
            let mut find = Find { start, end, name, found: None, text, parsed: HashMap::default(), depth: 0 };
            find.visit_body(ast.get_stmts());
            find.found
        };
        match found {
            Some(At::Receiver(receiver)) => {
                let mut origins = HashSet::new();
                for (symbol, _) in Self::evaluated(session, file, &receiver) {
                    match symbol {
                        // `self.name`, `Class.name`: the alias of the body of the class, or of a base that has it (as
                        // Python finds it, along the bases); all its bindings there, an import bound again
                        // (`cal = staticmethod(cal)`) included
                        SymbolKey::Class(class) => {
                            let st = session.st();
                            let mut classes = std::collections::VecDeque::from([class]);
                            let mut seen = HashSet::new();
                            while let Some(class) = classes.pop_front() {
                                if !seen.insert(class) {
                                    continue;
                                }
                                let members: Vec<SymbolKey> = st
                                    .iter_symbols(class.into())
                                    .find(|(member, _)| member.as_str() == name)
                                    .map(|(_, sections)| sections.values().flatten().copied().collect())
                                    .unwrap_or_default();
                                if !members.is_empty() {
                                    let of_class = st.get_file(class.into()).unwrap_or(file);
                                    origins.extend(Self::alias_origins_of(session, of_class, &members, name));
                                    break;
                                }
                                classes.extend(st[class].bases.iter().filter_map(|base| base.upgrade(st)));
                            }
                        }
                        _ => {
                            if let Some(module) = symbol.as_source_file_key() {
                                origins.insert(Self::alias_origin(session, module, None, name));
                            }
                        }
                    }
                }
                origins
            }
            Some(At::Import(range, bound)) => {
                let scope = session.st().get_scope_symbol(file, range.start().to_u32(), false);
                AstUtils::build_scope(session, scope);
                match session.st().get_positioned_symbol(scope, &bound, &range) {
                    Some(variable) => Self::alias_origins_of(session, file, &[variable], name),
                    None => HashSet::new(),
                }
            }
            None => {
                let scope = session.st().get_scope_symbol(file, end.to_u32(), false);
                AstUtils::build_scope(session, scope);
                let bindings = SymbolTable::infer_name(session.sync_odoo, scope, name, Some(end.to_u32())).symbols;
                Self::alias_origins_of(session, file, &bindings, name)
            }
        }
    }

    /// The parameter `name` of a function, that a call can name.
    fn parameter(session: &SessionInfo, function: SymbolKey, name: &str) -> Option<VariableKey> {
        let SymbolKey::Function(function) = function else {
            return None;
        };
        session.st()[function]
            .args
            .iter()
            .filter(|arg| matches!(arg.arg_type, ArgumentType::ARG | ArgumentType::KWORD_ONLY))
            .filter_map(|arg| arg.symbol.upgrade(session.st()))
            .find(|&parameter| session.st()[parameter].name == name)
    }

    /// The functions whose parameters are renamed with those of `function`: itself, the same method in the hierarchy
    /// (not for a constructor) and the signatures of its overloads.
    fn renamed_with(session: &SessionInfo, function: SymbolKey) -> Vec<SymbolKey> {
        let st = session.st();
        let method = st.parent(function).is_some_and(|parent| parent.typ() == SymType::CLASS)
            && !matches!(st.name(function).as_str(), "__init__" | "__new__");
        let mut functions = match method {
            true => HierarchyFeature::same_member(session, function),
            false => vec![function],
        };
        functions.extend(HierarchyFeature::overloads(session, function));
        functions
    }

    /// What of `callee`, called in `file`, takes the keyword argument `name`: the parameter of a function; of a class,
    /// the parameter of its constructor and the field that is one. For a class pattern: the attribute of the class.
    fn takers(
        session: &mut SessionInfo,
        file: SourceFileKey,
        callee: SymbolKey,
        name: &str,
        pattern: bool,
    ) -> Vec<SymbolKey> {
        let mut takers: Vec<SymbolKey> = Self::parameter(session, callee, name)
            .map(SymbolKey::from)
            .into_iter()
            .collect();
        if let SymbolKey::Class(_) = callee {
            let module = session.st().find_module(file);
            if !pattern {
                for method in ["__init__", "__new__"] {
                    for constructor in
                        SymbolTable::get_member_symbol(session, callee, method, module, true, false, true, false, false)
                            .0
                    {
                        takers.extend(Self::parameter(session, constructor, name).map(SymbolKey::from));
                    }
                }
            }
            for field in
                SymbolTable::get_member_symbol(session, callee, name, module, true, false, false, pattern, false).0
            {
                // also of a base
                if let Some(class) = Self::class_of_attribute(session, field)
                    && (pattern || Self::is_constructor_parameter(session, class, field))
                {
                    takers.push(field);
                }
            }
        }
        takers
    }

    /// What is renamed with `taker`, a parameter or a field named `name`.
    fn taker_members(session: &SessionInfo, taker: SymbolKey, name: &str) -> Vec<SymbolKey> {
        if let Some(function) = session.st().parent(taker)
            && Self::parameter(session, function, name).is_some_and(|parameter| SymbolKey::from(parameter) == taker)
        {
            return Self::renamed_with(session, function)
                .into_iter()
                .filter_map(|member| Self::parameter(session, member, name).map(SymbolKey::from))
                .collect();
        }
        HierarchyFeature::same_member(session, taker)
    }

    /// The class whose objects have the attribute `declaration`: a variable or a property of it, or a name its methods
    /// assign (`self.x = …`).
    fn class_of_attribute(session: &SessionInfo, declaration: SymbolKey) -> Option<ClassKey> {
        let class = match declaration {
            SymbolKey::Variable(variable) => session
                .st()
                .ext_symbol_target(variable)
                .or_else(|| session.st().parent(declaration)),
            SymbolKey::Function(function) if session.st()[function].is_property => session.st().parent(declaration),
            _ => None,
        };
        match class {
            Some(SymbolKey::Class(class)) => Some(class),
            _ => None,
        }
    }

    /// Whether the attribute `declaration` of `class` is a parameter of the constructor of the class: a field of a
    /// dataclass or of a named tuple.
    fn is_constructor_parameter(session: &SessionInfo, class: ClassKey, declaration: SymbolKey) -> bool {
        let st = session.st();
        if st.parent(declaration) != Some(class.into()) {
            return false;
        }
        let Some(file) = st.get_file(class.into()) else {
            return false;
        };
        let Some(info) = session.file_mgr().get_file_info(st.file_path(file)) else {
            return false;
        };
        let Some(text) = session.file_mgr()[info]
            .text_document()
            .map(|document| document.contents())
        else {
            return false;
        };
        let slice = |range: TextRange| text.get(range.start().to_usize()..range.end().to_usize());
        // an annotated attribute
        let annotated = text
            .get(st.range(declaration).start().to_usize()..)
            .and_then(|rest| rest.strip_prefix(st.name(declaration).as_str()))
            .is_some_and(|rest| rest.trim_start().starts_with(':'));
        let decorators =
            slice(TextRange::new(st[class].range.start(), st[class].body_range.start())).unwrap_or_default();
        annotated
            && (decorators
                .lines()
                .any(|line| line.trim_start().starts_with('@') && line.contains("dataclass"))
                || st[class]
                    .bases
                    .iter()
                    .filter_map(|base| base.upgrade(st))
                    .any(|base| st[base].name == "NamedTuple"))
    }

    /// The functions and the classes that a call of `callee` in `file` calls. `None` when it may call another thing.
    fn callees(session: &mut SessionInfo, file: SourceFileKey, name: &KeywordName) -> Vec<SymbolKey> {
        let mut callees = Self::called(session, file, &name.callee);
        if name.class {
            let module = session.st().find_module(file);
            return callees
                .into_iter()
                .filter(|callee| matches!(callee, SymbolKey::Class(_)))
                .flat_map(|class| {
                    SymbolTable::get_member_symbol(
                        session,
                        class,
                        "__init_subclass__",
                        module,
                        true,
                        false,
                        true,
                        false,
                        false,
                    )
                    .0
                })
                .collect();
        }
        // what is called through `partial(f, name=1)`, `replace(record, name=1)`, `record._replace(name=1)`
        let through = |session: &SessionInfo, callee: &SymbolKey, tree: (&str, &[&str])| {
            session
                .sync_odoo
                .match_tree_from_any_entry(*callee, (&[tree.0], tree.1))
        };
        if let [callee] = callees.as_slice()
            && let Some(first) = name.first.as_ref()
        {
            if through(session, callee, ("functools", &["partial"])) {
                callees = Self::called(session, file, first);
            } else if through(session, callee, ("dataclasses", &["replace"]))
                || through(session, callee, ("copy", &["replace"]))
            {
                callees = Self::classes_of(session, file, first);
            }
        }
        if let Expr::Attribute(attribute) = &name.callee
            && attribute.attr.as_str() == "_replace"
            && callees.iter().all(|&callee| session.st().is_external(callee))
        {
            callees = Self::classes_of(session, file, &attribute.value);
        }
        callees
    }

    /// What the expression is: the symbols, with whether each is an instance of the class.
    fn evaluated(session: &mut SessionInfo, file: SourceFileKey, expr: &Expr) -> Vec<(SymbolKey, bool)> {
        let scope = session.st().get_scope_symbol(file, expr.start().to_u32(), false);
        AstUtils::build_scope(session, scope);
        let (evaluations, _) = Evaluation::eval_from_ast(session, expr, scope, &expr.end(), false, &mut vec![]);
        let mut found = vec![];
        for evaluation in evaluations {
            let symbol = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            for followed in SymbolTable::follow_ref(&symbol, session, None, false, false, None, None) {
                let is_instance = matches!(
                    &followed,
                    EvaluationSymbolPtr::WEAK(weak) | EvaluationSymbolPtr::SELF(weak)
                        if weak.is_instance() == Some(true)
                );
                if let Some(symbol) = followed.upgrade_weak(session.st()) {
                    found.push((symbol, is_instance));
                }
            }
        }
        found
    }

    fn called(session: &mut SessionInfo, file: SourceFileKey, expr: &Expr) -> Vec<SymbolKey> {
        let mut callees = vec![];
        for (symbol, is_instance) in Self::evaluated(session, file, expr) {
            match symbol {
                SymbolKey::Class(_) if is_instance => {
                    let module = session.st().find_module(file);
                    callees.extend(
                        SymbolTable::get_member_symbol(
                            session, symbol, "__call__", module, true, false, true, false, false,
                        )
                        .0,
                    );
                }
                SymbolKey::Class(_) | SymbolKey::Function(_) => callees.push(symbol),
                _ => {}
            }
        }
        callees
    }

    fn classes_of(session: &mut SessionInfo, file: SourceFileKey, expr: &Expr) -> Vec<SymbolKey> {
        Self::evaluated(session, file, expr)
            .into_iter()
            .filter(|(symbol, is_instance)| *is_instance && matches!(symbol, SymbolKey::Class(_)))
            .map(|(symbol, _)| symbol)
            .collect()
    }

    /// The keyword names `name` of the calls of `callees` (and the class patterns of them). In the modules that are
    /// loaded: all those of the workspace are. `None` when one of these calls may also call what takes the argument and
    /// is not among those `renamed`: its name can be neither changed nor kept.
    fn keyword_names(
        session: &mut SessionInfo,
        callees: &HashSet<SymbolKey>,
        renamed: &HashSet<SymbolKey>,
        name: &str,
        kinds: KeywordKinds,
    ) -> Option<Vec<(Uri, Range)>> {
        if callees.is_empty() {
            return Some(vec![]);
        }
        // a method is called by its name, an `__init__` or a `__call__` by another
        let methods: Option<HashSet<String>> = callees
            .iter()
            .map(|&callee| {
                let is_method = matches!(callee, SymbolKey::Function(_))
                    && session
                        .st()
                        .parent(callee)
                        .is_some_and(|parent| parent.typ() == SymType::CLASS);
                let method = session.st().name(callee).to_string();
                (is_method
                    && !matches!(
                        method.as_str(),
                        "__init__" | "__new__" | "__call__" | "__init_subclass__"
                    ))
                .then_some(method)
            })
            .collect();
        let mut files: HashSet<SourceFileKey> = HashSet::new();
        for &callee in callees {
            files.extend(ReferenceFeature::python_files_using(session, callee, name));
        }
        let encoding = session.sync_odoo.encoding;
        let mut found = vec![];
        for file in files {
            if session.sync_odoo.is_request_cancelled() {
                break;
            }
            let path = session.st().file_path(file).to_string();
            let Some(info) = session.file_mgr().get_file_info(&path) else {
                continue;
            };
            let spells = session.file_mgr()[info].text_document().is_some_and(|document| {
                let text = document.contents();
                text.match_indices(name)
                    .any(|(index, _)| text[index + name.len()..].trim_start().starts_with('='))
                    && methods
                        .as_ref()
                        .is_none_or(|methods| methods.iter().any(|method| text.contains(method.as_str())))
            });
            if !spells {
                continue;
            }
            FileMgr::ensure_ast(session, info);
            let Some(ast) = session.file_mgr()[info].file_info_ast.ast.as_py_ast().cloned() else {
                continue;
            };
            let mut names = KeywordNames {
                name,
                kinds,
                found: vec![],
            };
            names.visit_body(ast.get_stmts());
            for keyword in names.found {
                // another method; `partial(obj.method, name=1)` calls what its first argument is
                if let Expr::Attribute(attribute) = &keyword.callee
                    && !(keyword.first.is_some() && attribute.attr.as_str() == "partial")
                    && methods
                        .as_ref()
                        .is_some_and(|methods| !methods.contains(attribute.attr.as_str()))
                {
                    continue;
                }
                let called = Self::callees(session, file, &keyword);
                if !called.iter().any(|callee| callees.contains(callee)) {
                    continue;
                }
                let place = (
                    FileMgr::pathname2uri(&path),
                    session.file_mgr()[info].text_range_to_range(keyword.range, encoding),
                );
                // what lacks the parameter cannot take the argument
                if called.iter().any(|&callee| {
                    !renamed.contains(&callee) && !Self::takers(session, file, callee, name, keyword.pattern).is_empty()
                }) {
                    Self::log_two_takers(session, &path, place.1, name);
                    return None;
                }
                if !found.contains(&place) {
                    found.push(place);
                }
            }
        }
        Some(found)
    }

    fn log_two_takers(session: &SessionInfo, path: &str, range: Range, name: &str) {
        session.log_message(
            MessageType::INFO,
            format!(
                "Rename of `{name}` refused: what is called at {path}:{} may take it as another parameter too",
                range.start.line + 1
            ),
        );
    }

    /// The parameter, or the field of a dataclass, that the keyword argument at `range` names. `None` when no keyword
    /// argument is there, `Some(None)` when what it names is not known, or may be one of several parameters.
    fn named_by_keyword(
        session: &mut SessionInfo,
        file: SourceFileKey,
        info: FileInfoKey,
        name: &str,
        range: TextRange,
    ) -> Option<Option<TextDocumentPositionParams>> {
        let ast = session.file_mgr()[info].file_info_ast.ast.as_py_ast().cloned()?;
        let mut names = KeywordNames {
            name,
            kinds: KeywordKinds {
                calls: true,
                patterns: true,
            },
            found: vec![],
        };
        names.visit_body(ast.get_stmts());
        names.found.retain(|keyword| keyword.range == range);
        let pattern = names.found.first()?.pattern;
        let callees: Vec<SymbolKey> = names
            .found
            .iter()
            .flat_map(|keyword| Self::callees(session, file, keyword))
            .collect();
        // by callee that takes it
        let taken: Vec<Vec<SymbolKey>> = callees
            .into_iter()
            .map(|callee| Self::takers(session, file, callee, name, pattern))
            .filter(|takers| !takers.is_empty())
            .collect();
        if let Some((first, others)) = taken.split_first()
            && !others.is_empty()
        {
            let members: HashSet<SymbolKey> = first
                .iter()
                .flat_map(|&taker| Self::taker_members(session, taker, name))
                .collect();
            if others
                .iter()
                .any(|takers| !takers.iter().any(|taker| members.contains(taker)))
            {
                let path = session.file_mgr()[info].uri.clone();
                let range = session.file_mgr()[info].text_range_to_range(range, session.sync_odoo.encoding);
                Self::log_two_takers(session, &path, range, name);
                return Some(None);
            }
        }
        for parameter in taken.into_iter().flatten() {
            // of the workspace: its file is not opened on its own for it
            if Self::is_editable(session, parameter)
                && let Some((uri, _, range)) = HierarchyFeature::location(session, parameter)
            {
                return Some(Some(TextDocumentPositionParams {
                    text_document: lsp_types::TextDocumentIdentifier { uri },
                    position: range.start,
                }));
            }
        }
        Some(None)
    }

    /// Whether a file at `path` holds Python code.
    fn is_python_source(path: &str) -> bool {
        path.ends_with(".py") || path.ends_with(".pyi") || FileMgr::is_untitled(path)
    }

    fn part_quote<'a>(text: &'a str, part: &StringPart) -> Option<&'a str> {
        let closer = text.get(part.content.end().to_usize()..part.range.end().to_usize())?;
        if closer.is_empty() || !closer.bytes().all(|byte| byte == b'\'' || byte == b'"') {
            return None;
        }
        let opener = text.get(part.range.start().to_usize()..part.content.start().to_usize())?;
        opener.ends_with(closer).then_some(closer)
    }

    /// The edits replacing the source span `raw` of a string literal with `new_text`. Across implicit string parts
    /// mixed quote delimiters or comments between parts are split into one edit per part (the first gets the name,
    /// the others are cleared), so the result stays valid and keeps its comments and newlines; same-delimiter parts
    /// without comments keep one edit over the raw span.
    fn string_span_edits(
        text: &str,
        strings: &StringIndex,
        raw: TextRange,
        new_text: &str,
    ) -> Vec<(TextRange, String)> {
        let Some(string) = strings.containing_range(raw) else {
            return vec![(raw, new_text.to_string())];
        };
        let mut parts: Vec<&StringPart> = string
            .parts
            .iter()
            .filter(|part| part.range.end() > raw.start() && part.range.start() < raw.end())
            .collect();
        parts.sort_by_key(|part| part.range.start());
        if parts.is_empty() {
            return vec![(raw, new_text.to_string())];
        }
        let first_quote = parts.first().and_then(|part| Self::part_quote(text, part));
        let same_delimiters = first_quote.is_some()
            && parts.iter().all(|part| Self::part_quote(text, part) == first_quote);
        let comment_between_parts = parts.windows(2).any(|pair| {
            let from = pair[0].range.end().to_usize();
            let to = pair[1].range.start().to_usize();
            text.get(from..to).is_some_and(|gap| gap.contains('#'))
        });
        if same_delimiters && !comment_between_parts {
            return vec![(raw, new_text.to_string())];
        }
        let mut edits = vec![];
        let mut first = true;
        for part in parts {
            let start = raw.start().max(part.content.start());
            let end = raw.end().min(part.content.end());
            if start < end {
                if first {
                    edits.push((TextRange::new(start, end), new_text.to_string()));
                    first = false;
                } else {
                    edits.push((TextRange::new(start, end), String::new()));
                }
            }
        }
        if edits.is_empty() {
            vec![(raw, new_text.to_string())]
        } else {
            edits
        }
    }

    fn span_edits_for_file(
        file: &EditedFile,
        raw: TextRange,
        new_text: &str,
    ) -> Vec<(TextRange, String)> {
        let raw_text = file
            .text
            .get(raw.start().to_usize()..raw.end().to_usize())
            .unwrap_or_default();
        if raw_text.contains(['\'', '"', '#']) {
            Self::string_span_edits(&file.text, file.strings(), raw, new_text)
        } else {
            vec![(raw, new_text.to_string())]
        }
    }

    fn add_span_edits(
        edits: &mut Edits,
        uri: &Uri,
        file: &EditedFile,
        raw: TextRange,
        new_text: &str,
        encoding: PositionEncoding,
    ) {
        for (span, text) in Self::span_edits_for_file(file, raw, new_text) {
            edits.add(uri, file.range(span, encoding), text);
        }
    }

    fn occurrence_cursor_valid(strings: &StringIndex, occurrence: &Occurrence, offset: usize) -> bool {
        let range = occurrence.range;
        if offset == range.end().to_usize() {
            return true;
        }
        if let Some(string) = strings.containing_range(range) {
            if string.mapped() {
                for index in 0..string.starts.len() {
                    let start = string.starts[index] as usize;
                    let end = string.ends[index] as usize;
                    let span = TextRange::new(TextSize::new(start as u32), TextSize::new(end as u32));
                    if range.start() <= span.start()
                        && span.end() <= range.end()
                        && offset >= start
                        && offset < end
                    {
                        return true;
                    }
                }
                return false;
            }
            return string.parts.iter().any(|part| {
                let start = range.start().max(part.content.start()).to_usize();
                let end = range.end().min(part.content.end()).to_usize();
                start < end && offset >= start && offset < end
            });
        }
        offset >= range.start().to_usize() && offset <= range.end().to_usize()
    }

    /// Replaces `name` in a Python string literal at `range` by decoding it (also across implicit parts and
    /// escapes). `None` when the range is not in a string literal that names `name`.
    fn python_string_edits(
        file: &IndexedText,
        strings: &StringIndex,
        range: Range,
        name: &str,
        model: bool,
        encoding: PositionEncoding,
        new_text: &str,
    ) -> Option<Vec<(Range, String)>> {
        let from = file.offset(range.start, encoding).to_usize();
        let to = file.offset(range.end, encoding).to_usize();
        let raw = TextRange::new(TextSize::new(from as u32), TextSize::new(to as u32));
        let string = strings.containing_range(raw)?;
        let raw_slice = file.text.get(from..to)?;
        if raw_slice == name {
            return Some(vec![(file.range(raw, encoding), new_text.to_string())]);
        }
        let mut target: Option<(usize, usize)> = None;
        if model {
            if string.value.as_str() == name {
                target = Some((0, string.value.len()));
            }
        } else {
            let decoded_slice = if string.range == raw {
                Some((0usize, string.value.len(), string.value.as_str()))
            } else if let Some((start, end)) = string.decoded_range_for_raw(raw) {
                string.value.get(start..end).map(|slice| (start, end, slice))
            } else {
                None
            };
            if let Some((start, end, slice)) = decoded_slice {
                if slice == name {
                    target = Some((start, end));
                } else if let Some(index) = word_indices(slice, name).last() {
                    target = Some((start + index, start + index + name.len()));
                }
            }
        }
        let (start, end) = target?;
        let raw_span = string.raw_span(start, end)?;
        let edits = Self::string_span_edits(&file.text, strings, raw_span, new_text);
        Some(
            edits
                .into_iter()
                .map(|(span, text)| (file.range(span, encoding), text))
                .collect(),
        )
    }

    /// The raw range of `name` in the annotation string literal at `raw`, also when the occurrence has no
    /// `PythonScopes` occurrence (e.g. the type argument of a cast through an unresolved alias).
    fn annotation_fallback_range(
        text: &str,
        strings: &StringIndex,
        raw: TextRange,
        name: &str,
    ) -> Option<TextRange> {
        let string = strings.containing_range(raw)?;
        if let Some((start, end)) = string.decoded_range_for_raw(raw)
            && string.value.get(start..end) == Some(name)
        {
            return string.raw_span(start, end);
        }
        let parsed = crate::features::ast_utils::parse_annotation_string(&string.literal, text)?;
        let mut flat = vec![];
        parsed.flatten(&mut flat);
        struct Names<'a> {
            name: &'a str,
            ranges: &'a mut Vec<TextRange>,
        }
        impl<'a> Visitor<'a> for Names<'_> {
            fn visit_expr(&mut self, expr: &'a Expr) {
                match expr {
                    Expr::Name(node) if node.id.as_str() == self.name => self.ranges.push(node.range()),
                    Expr::Attribute(attribute) if attribute.attr.as_str() == self.name => {
                        self.ranges.push(attribute.attr.range())
                    }
                    _ => {},
                }
                visitor::walk_expr(self, expr);
            }
        }
        let mut candidates = vec![];
        for (_, expr) in flat.iter() {
            let mut names = Names { name, ranges: &mut candidates };
            names.visit_expr(expr);
        }
        candidates.sort_by_key(|range| range.start());
        candidates.dedup();
        if candidates.is_empty() {
            return None;
        }
        if candidates.len() == 1 && string.range.contains_range(raw) {
            return Some(candidates[0]);
        }
        if let Some(exact) = candidates.iter().copied().find(|range| *range == raw) {
            return Some(exact);
        }
        let overlapping: Vec<TextRange> = candidates
            .iter()
            .copied()
            .filter(|range| range.start() < raw.end() && raw.start() < range.end())
            .collect();
        (overlapping.len() == 1).then_some(overlapping[0])
    }

    /// Whether the reference of a class named `name` at `raw` is another name of it: its model in a string.
    /// A string literal is a model string only when its decoded whole content is one of `models`.
    fn names_model_range(
        text: &str,
        strings: Option<&StringIndex>,
        raw: TextRange,
        name: &str,
        models: &[String],
    ) -> bool {
        if models.is_empty() {
            return false;
        }
        if let Some(strings) = strings
            && let Some(string) = strings.containing_range(raw)
        {
            return models.iter().any(|model| model == &string.value);
        }
        let Some(slice) = text.get(raw.start().to_usize()..raw.end().to_usize()) else {
            return false;
        };
        let is_quote = |c: char| c == '\'' || c == '"';
        let quoted = slice.starts_with(is_quote)
            || (text.get(..raw.start().to_usize()).is_some_and(|before| before.ends_with(is_quote))
                && text
                    .get(raw.end().to_usize()..)
                    .is_some_and(|after| after.starts_with(is_quote)));
        if quoted {
            return slice.trim_matches(['\'', '"']) != name || models.iter().any(|model| model == name);
        }
        slice != name && !slice.strip_suffix(name).is_some_and(|before| before.ends_with('.'))
    }

    /// Replaces `name` in the reference at `location` (a data file, a string).
    #[allow(clippy::too_many_arguments)]
    fn edit_at(
        session: &SessionInfo,
        edits: &mut Edits,
        target: &Target,
        location: &Location,
        name: &str,
        new_name: &str,
        model: bool,
        from: &Uri,
    ) {
        let path = FileMgr::uri2pathname(location.uri.as_str());
        let is_python = Self::is_python_source(&path);
        let encoding = session.sync_odoo.encoding;
        let text = edits
            .texts
            .entry(location.uri.clone())
            .or_insert_with(|| HierarchyFeature::text_of(session, &path).map(CachedText::of));
        let Some(text) = text.as_ref() else {
            return;
        };
        if !model
            && let Some(models) = &target.class_models
            && !models.is_empty()
        {
            let strings = is_python.then(|| text.strings());
            if Self::names_model(&text.indexed, strings, location.range, name, models, &path, encoding) {
                return;
            }
        }
        let mut site_edits: Vec<(Range, String)> = vec![];
        let raw_from = text.offset(location.range.start, encoding).to_usize();
        let raw_to = text.offset(location.range.end, encoding).to_usize();
        let raw_slice = text.text.get(raw_from..raw_to).unwrap_or_default();
        if is_python {
            if raw_slice == name {
                site_edits.push((location.range, new_name.to_string()));
            } else {
                let maybe_string = raw_slice.contains(['\'', '"', '\\'])
                    || raw_slice.contains('\n')
                    || raw_slice.contains('\r');
                if maybe_string
                    && let Some(found) = Self::python_string_edits(
                        &text.indexed,
                        text.strings(),
                        location.range,
                        name,
                        model,
                        encoding,
                        new_name,
                    )
                {
                    site_edits = found;
                }
                if site_edits.is_empty()
                    && let Some(range) = Self::name_range(&text.indexed, location.range, name, model, encoding)
                {
                    site_edits.push((range, new_name.to_string()));
                }
            }
        } else if let Some(range) = Self::name_range(&text.indexed, location.range, name, model, encoding) {
            site_edits.push((range, new_name.to_string()));
        }
        if site_edits.is_empty() {
            return;
        }
        // no edit of a file that is not the user's, whatever leads to it
        if !Self::is_editable_file(session, &location.uri, from) {
            edits.refused = true;
            return;
        }
        for (range, value) in site_edits {
            edits.add(&location.uri, range, value);
        }
    }

    /// Replaces the name of `target` in the reference at `location` of a Python file: a name of one of the scopes that
    /// declare or import it, an attribute, or a string.
    fn edit_python(
        session: &SessionInfo,
        edits: &mut Edits,
        target: &Target,
        file: &EditedFile,
        location: &Location,
        from: &Uri,
        new_name: &str,
    ) {
        let encoding = session.sync_odoo.encoding;
        let range = TextRange::new(
            file.offset(location.range.start, encoding),
            file.offset(location.range.end, encoding),
        );
        let Some(slice) = file.text.get(range.start().to_usize()..range.end().to_usize()) else {
            return;
        };
        if let Some(occurrence) = file.scopes.at(range.start())
            && occurrence.name == target.name
        {
            // none for a name read in a class before the class binds it, or for what a star import binds
            let bound = file
                .scopes
                .binding(occurrence)
                .filter(|_| !file.scopes.is_read_in_class(occurrence));
            if occurrence.kind == NameKind::ImportFrom && bound.is_some_and(|scope| file.roots.contains(&scope)) {
                return;
            }
            if bound.is_none() && occurrence.range == range {
                // the range of the occurrence is the span of the name itself, also when it is written across
                // string parts or escapes in an annotation written as a string (`"It" "em"`, `"\u0049tem"`)
                if let Some(models) = target.class_models.as_deref()
                    && !models.is_empty()
                    && Self::names_model_range(
                        &file.text,
                        Some(file.strings()),
                        occurrence.range,
                        &target.name,
                        models,
                    )
                {
                    return;
                }
                if !Self::is_editable_file(session, &location.uri, from) {
                    edits.refused = true;
                    return;
                }
                Self::add_span_edits(edits, &location.uri, file, occurrence.range, new_name, encoding);
                return;
            }
            // those of the scopes follow all together
            if occurrence.range == range || bound.is_some() {
                let handled = bound.is_some_and(|scope| file.roots.contains(&scope));
                if handled {
                    return;
                }
                if (occurrence.range == range || range.contains_range(occurrence.range))
                    && !matches!(
                        occurrence.kind,
                        NameKind::ImportFrom | NameKind::Import | NameKind::ImportDotted | NameKind::ImportAlias
                    )
                {
                    // a reference whose scope is not one of the roots (e.g. a method annotation resolved lazily)
                    if let Some(models) = target.class_models.as_deref()
                        && !models.is_empty()
                        && Self::names_model_range(
                            &file.text,
                            Some(file.strings()),
                            occurrence.range,
                            &target.name,
                            models,
                        )
                    {
                        return;
                    }
                    if !Self::is_editable_file(session, &location.uri, from) {
                        edits.refused = true;
                        return;
                    }
                    Self::add_span_edits(edits, &location.uri, file, occurrence.range, new_name, encoding);
                    return;
                }
                return;
            }
        }
        let is_quote = |c: char| c == '\'' || c == '"';
        // `name as other`
        if let Some(rest) = slice.strip_prefix(target.name.as_str())
            && rest.starts_with(char::is_whitespace)
            && rest.trim_start().starts_with("as ")
        {
            let name = TextRange::at(range.start(), TextSize::of(target.name.as_str()));
            let location = Location {
                uri: location.uri.clone(),
                range: file.range(name, encoding),
            };
            Self::edit_at(session, edits, target, &location, &target.name, new_name, false, from);
        } else if slice == target.name
            || slice
                .strip_suffix(target.name.as_str())
                .is_some_and(|before| before.ends_with('.'))
            || slice.starts_with(is_quote)
            || slice.starts_with(|c: char| "bBrRuUfF".contains(c)) && slice.ends_with(is_quote)
        {
            Self::edit_at(session, edits, target, location, &target.name, new_name, false, from);
        } else if let Some(raw_span) = Self::annotation_fallback_range(&file.text, file.strings(), range, &target.name) {
            if let Some(models) = target.class_models.as_deref()
                && !models.is_empty()
                && Self::names_model_range(&file.text, Some(file.strings()), raw_span, &target.name, models)
            {
                return;
            }
            if !Self::is_editable_file(session, &location.uri, from) {
                edits.refused = true;
                return;
            }
            Self::add_span_edits(edits, &location.uri, file, raw_span, new_name, encoding);
        }
    }

    /// Replaces all the occurrences of the name of `target` in the scopes of `file` that declare or import it.
    fn edit_scopes(
        session: &SessionInfo,
        edits: &mut Edits,
        target: &Target,
        uri: &Uri,
        file: &EditedFile,
        from: &Uri,
        new_name: &str,
        locations: &[TextRange],
    ) {
        if file.roots.is_empty() {
            return;
        }
        if !Self::is_editable_file(session, uri, from) {
            edits.refused = true;
            return;
        }
        let encoding = session.sync_odoo.encoding;
        let annotations = file.annotation_ranges();
        for &scope in file.roots.iter() {
            for occurrence in file
                .scopes
                .bound_to(scope, &target.name)
                .filter(|occurrence| !file.scopes.is_read_in_class(occurrence))
            {
                if annotations.iter().any(|range| range.contains_range(occurrence.range))
                    && !locations.iter().any(|range| {
                        *range == occurrence.range
                            || range.contains_range(occurrence.range)
                            || occurrence.range.contains_range(*range)
                    })
                {
                    continue;
                }
                match occurrence.kind {
                    NameKind::ImportFrom | NameKind::Import if !file.imports.contains(&occurrence.range.start()) => {
                        let value = format!("{} as {}", target.name, new_name);
                        Self::add_span_edits(edits, uri, file, occurrence.range, &value, encoding);
                    }
                    NameKind::ImportDotted => edits.refused = true,
                    _ => Self::add_span_edits(edits, uri, file, occurrence.range, new_name, encoding),
                }
            }
        }
    }

    /// The uses of the XML id `xml_id` (`model_<name>`) of the model `model_name` in each module
    /// that has a class of the model.
    fn model_xml_id_references(session: &mut SessionInfo, model_name: &str, xml_id: &str) -> Vec<Location> {
        let mut locations = vec![];
        for module in Self::modules_of(session, &[oyarn!("{}", model_name)]) {
            // only where the module has the id (a class of the model registers it)
            if ModuleSymbol::get_xml_id(session.st(), module, xml_id).is_some_and(|ids| !ids.is_empty(session.st())) {
                locations.extend(ReferenceFeature::xml_id_references(session, module, xml_id));
            }
        }
        locations
    }

    /// The comments of the gettext catalogues that name what is renamed: `#: model:<model>,<field>:<module>.<xml_id>`,
    /// where the XML id may be one Odoo builds from the model and the field. Without it Odoo drops the translation.
    /// Read are the catalogues of the modules that declare the model or the field and of those the rename edits a file
    /// of: a module exports the records it has.
    fn edit_catalogues(
        session: &mut SessionInfo,
        edits: &mut Edits,
        target: &Target,
        fields: &HashSet<SymbolKey>,
        new_name: &str,
        from: &Uri,
    ) {
        if !target.model && !target.xml_id && fields.is_empty() {
            return;
        }
        let spelled = |model: &str| model.replace('.', "_");
        let models: Vec<OYarn> = if target.model {
            vec![oyarn!("{}", target.name)]
        } else if target.xml_id {
            vec![]
        } else {
            // also those that have the field from a mixin
            let all: Vec<OYarn> = session.model_mgr().iter_models().map(|(name, _)| name.clone()).collect();
            all.into_iter()
                .filter(|model| {
                    XmlAstUtils::resolve_member_on_model(session, model, &target.name, None, false)
                        .iter()
                        .any(|symbol| fields.contains(symbol))
                })
                .collect()
        };
        let declaring: HashSet<ModuleKey> = Self::modules_of(session, &models).into_iter().collect();
        let edited: HashSet<String> = edits.changes.keys().map(|uri| FileMgr::uri2pathname(uri.as_str())).collect();
        let modules: Vec<(String, ModuleKey)> = session
            .sync_odoo
            .modules
            .iter()
            .filter_map(|(name, module)| Some((name.to_string(), module.upgrade(session.st())?)))
            .collect();
        let declaring_names: HashSet<&str> =
            modules.iter().filter(|(_, module)| declaring.contains(module)).map(|(name, _)| name.as_str()).collect();
        let member = format!("__{}", target.name);
        let encoding = session.sync_odoo.encoding;
        for (_, module) in modules.iter() {
            let root = format!("{}/", session.st()[*module].path);
            if !declaring.contains(module) && !edited.iter().any(|path| path.starts_with(&root)) {
                continue;
            }
            for path in PoNavigation::catalogues(session, *module) {
                if session.sync_odoo.is_request_cancelled() {
                    return;
                }
                let uri = FileMgr::pathname2uri(&path);
                if !Self::is_editable_file(session, &uri, from) {
                    continue;
                }
                // one that is not opened may have changed on the disk since it was read
                let opened = session.sync_odoo.opened_files.contains(&path);
                let text = match opened {
                    true => HierarchyFeature::text_of(session, &path),
                    false => crate::utils::read_source(&path).ok(),
                };
                let Some(text) = text.filter(|text| text.contains(&target.name) || text.contains(&spelled(&target.name))) else {
                    continue;
                };
                let mut found: Vec<(std::ops::Range<usize>, String)> = vec![];
                for reference in PoNavigation::record_references(&text) {
                    let (id, id_range) = reference.id;
                    if target.xml_id {
                        // the id of another module may be spelled alike
                        if id == target.name
                            && PoNavigation::resolve_xml_id(session, &format!("{}.{id}", reference.module))
                                .into_iter()
                                .filter_map(|symbol| session.st().get_file(symbol))
                                .any(|file| edited.contains(session.st().file_path(file)))
                        {
                            found.push((id_range, new_name.to_string()));
                        }
                        continue;
                    }
                    let (model, model_range) = reference.model;
                    if target.model && model == target.name {
                        found.push((model_range, new_name.to_string()));
                    }
                    let (field, field_range) = reference.field;
                    if !target.model && field == target.name && models.iter().any(|other| other.as_str() == model) {
                        found.push((field_range, new_name.to_string()));
                    }
                    // an id Odoo builds, in a module that has a class of the model
                    if !declaring_names.contains(reference.module) || !target.model && !id.contains(member.as_str()) {
                        continue;
                    }
                    let new_id = models.iter().find_map(|model| {
                        let old_model = spelled(model);
                        if target.model {
                            let new_model = spelled(new_name);
                            if id.strip_prefix("model_") == Some(old_model.as_str()) {
                                return Some(format!("model_{new_model}"));
                            }
                            return ["field_", "selection__"].iter().find_map(|prefix| {
                                let rest = id.strip_prefix(prefix)?.strip_prefix(old_model.as_str())?;
                                rest.starts_with("__").then(|| format!("{prefix}{new_model}{rest}"))
                            });
                        }
                        let named = format!("{old_model}{member}");
                        if id.strip_prefix("field_") == Some(named.as_str()) {
                            return Some(format!("field_{old_model}__{new_name}"));
                        }
                        let value = id.strip_prefix("selection__")?.strip_prefix(named.as_str())?;
                        value.starts_with("__").then(|| format!("selection__{old_model}__{new_name}{value}"))
                    });
                    if let Some(new_id) = new_id {
                        found.push((id_range, new_id));
                    }
                }
                if found.is_empty() {
                    continue;
                }
                let indexed = IndexedText::of(text);
                for (range, value) in found {
                    let range = TextRange::new(TextSize::new(range.start as u32), TextSize::new(range.end as u32));
                    edits.add(&uri, indexed.range(range, encoding), value);
                }
            }
        }
    }

    /// The modules that have a class of one of `models`.
    fn modules_of(session: &SessionInfo, models: &[OYarn]) -> Vec<ModuleKey> {
        let mut modules: Vec<ModuleKey> = models
            .iter()
            .filter_map(|model| session.model_mgr().get_model_key(model))
            .flat_map(|model| {
                session.model_mgr()[model]
                    .get_model_symbols(session.st(), None)
                    .collect::<Vec<_>>()
            })
            .filter_map(|symbol| symbol.as_class_key())
            .filter_map(|class| session.st().find_module(class))
            .collect();
        modules.sort();
        modules.dedup();
        modules
    }

    /// The XML ids that Odoo gives to the fields of the models (`field_<model>__<field>`) and to the values of their
    /// selections (`selection__<model>__<field>__<value>`), that are spelled in a file: those of the model that is
    /// renamed, or those of `fields` in all the models that have them. With the models they are of and the new id.
    fn generated_ids(
        session: &mut SessionInfo,
        target: &Target,
        fields: &HashSet<SymbolKey>,
        new_name: &str,
    ) -> Vec<(Vec<OYarn>, String, String)> {
        if !target.model && fields.is_empty() {
            return vec![];
        }
        let spelled = |model: &str| model.replace('.', "_");
        let mut found = vec![];
        for id in ReferenceFeature::generated_ids(session) {
            let (prefix, rest) = match id.strip_prefix("field_") {
                Some(rest) => ("field_", rest),
                None => ("selection__", id.strip_prefix("selection__").unwrap_or_default()),
            };
            if target.model {
                if let Some(rest) = rest
                    .strip_prefix(spelled(&target.name).as_str())
                    .filter(|rest| rest.starts_with("__"))
                {
                    let new_id = format!("{prefix}{}{rest}", spelled(new_name));
                    found.push((vec![oyarn!("{}", target.name)], id.clone(), new_id));
                }
                continue;
            }
            // `<model>__<field>`, with `__<value>` after it for a selection
            let name = format!("__{}", target.name);
            let Some((model, value)) = (match prefix {
                "field_" => rest.strip_suffix(name.as_str()).map(|model| (model, "")),
                _ => rest.split_once(format!("{name}__").as_str()),
            }) else {
                continue;
            };
            let models: Vec<OYarn> = session
                .model_mgr()
                .iter_models()
                .map(|(name, _)| name)
                .filter(|name| spelled(name) == model)
                .cloned()
                .collect();
            let models: Vec<OYarn> = models
                .into_iter()
                .filter(|model| {
                    XmlAstUtils::resolve_member_on_model(session, model, &target.name, None, false)
                        .iter()
                        .any(|symbol| fields.contains(symbol))
                })
                .collect();
            if !models.is_empty() {
                let value = if prefix == "field_" {
                    String::new()
                } else {
                    format!("__{value}")
                };
                found.push((models, id.clone(), format!("{prefix}{model}__{new_name}{value}")));
            }
        }
        found
    }

    /// Whether the target may be renamed to `new_name`. A Python name is an identifier that is no
    /// keyword. The parts of a model name and an XML id are no Python names, so a keyword is
    /// allowed there (`base_import.import`); an XML id may also have `-`.
    fn is_valid_new_name(new_name: &str, model: bool, xml_id: bool) -> bool {
        // `is_identifier` of Ruff refuses the keywords
        let is_word = |word: &str| is_identifier(word) || is_keyword(word);
        if model {
            new_name.split('.').all(is_word)
        } else if xml_id {
            is_word(&new_name.replace('-', "_"))
        } else {
            is_identifier(new_name)
        }
    }

    /// The name at the position, if it is a symbol of the workspace: an identifier, or the model
    /// name of a string (`'res.partner'`).
    fn target(session: &mut SessionInfo, params: &TextDocumentPositionParams) -> Option<Target> {
        let file = opened_file(session, &params.text_document.uri)?;
        let file_symbol = file.symbol_or_loader(session)?;
        let text = session.file_mgr()[file.info].text_document()?.contents().to_string();
        // an XML file that does not parse is read by the other features after a repair, never for an edit: a rename from
        // it would miss the file itself
        if session.file_mgr()[file.info].uri.ends_with(".xml") && roxmltree::Document::parse(&text).is_err() {
            return None;
        }
        let mut offset = session.file_mgr()[file.info].position_to_offset(
            params.position.line,
            params.position.character,
            session.sync_odoo.encoding,
        );
        let (mut start, mut end) = word_around(&text, offset, is_name_char);
        let mut identifier = text.get(start..end)?.to_string();
        let py_ast = session.file_mgr()[file.info].file_info_ast.ast.as_py_ast().cloned();
        let is_python = py_ast.is_some();
        let mut position = params.clone();
        // the key `default_<field>` of a context: the name of the field alone
        if let Some(field) = default_field(&identifier) {
            let of_field = session.file_mgr()[file.info]
                .offset_to_position((start + DEFAULT_PREFIX.len()) as u32, session.sync_odoo.encoding);
            let sources = ReferenceFeature::definition_sources(
                session,
                file_symbol,
                file.info,
                params.position.line,
                params.position.character,
            );
            if sources
                .iter()
                .flatten()
                .any(|source| source.origin_selection_range.is_some_and(|origin| origin.start == of_field))
            {
                identifier = field.to_string();
                start += DEFAULT_PREFIX.len();
                offset = offset.max(start);
                position.position = of_field;
            }
        }
        // a keyword argument is the parameter of what is called, whatever else has its name here. Checked before
        // building the scopes, which the recursive target builds only for the parameter it reaches.
        if is_python && !identifier.is_empty() {
            let name_range = TextRange::new(TextSize::new(start as u32), TextSize::new(end as u32));
            if let Some(named) = Self::named_by_keyword(session, file_symbol, file.info, &identifier, name_range) {
                let named = named?;
                let target = Self::target(session, &named)?;
                let range = session.file_mgr()[file.info].text_range_to_range(name_range, session.sync_odoo.encoding);
                return (target.name == identifier).then_some(Target {
                    keyword: Some(range),
                    ..target
                });
            }
        }
        let scopes = py_ast.as_ref().map(|ast| PythonScopes::new(ast.get_stmts(), &text));
        // inside an annotation written as a string (`"It" "em"`, `"\u0049tem"`), the word of the file is not the
        // name: take the name and the range the parsed annotation has. A normal identifier is found with `at`,
        // without walking the occurrences.
        if let Some(scopes) = scopes.as_ref() {
            let offset_size = TextSize::new(offset as u32);
            let raw_range = TextRange::new(TextSize::new(start as u32), TextSize::new(end as u32));
            let mut occurrence = scopes.at(raw_range.start()).filter(|occ| occ.range == raw_range);
            if occurrence.is_none() {
                occurrence = scopes.at(offset_size).filter(|occ| {
                    occ.range == raw_range || (raw_range.is_empty() && occ.range.start() == offset_size)
                });
            }
            if occurrence.is_none() {
                occurrence = scopes.occurrence_containing(offset_size);
            }
            // a cursor after the last character of an escaped or concatenated name is still at the end of the name
            if occurrence.is_none() && raw_range.end() > raw_range.start() && raw_range.end() == TextSize::new(offset as u32) {
                let previous = text
                    .get(..offset)
                    .and_then(|before| before.char_indices().next_back())
                    .map(|(index, _)| index);
                if let Some(previous) = previous
                    && previous < offset
                    && text.get(previous..offset).is_some_and(|c| c.chars().all(is_name_char))
                {
                    occurrence = scopes.occurrence_containing(TextSize::new(previous as u32));
                }
            }
            if let Some(occurrence) = occurrence {
                if occurrence.range == raw_range {
                    identifier = occurrence.name.clone();
                } else {
                    let raw_text = text.get(occurrence.range.start().to_usize()..occurrence.range.end().to_usize());
                    let valid = if raw_text == Some(occurrence.name.as_str()) {
                        offset >= occurrence.range.start().to_usize() && offset <= occurrence.range.end().to_usize()
                    } else if let Some(ast) = py_ast.as_ref() {
                        StringIndex::at(ast.get_stmts(), &text, occurrence.range)
                            .is_some_and(|strings| Self::occurrence_cursor_valid(&strings, occurrence, offset))
                    } else {
                        false
                    };
                    if valid {
                        identifier = occurrence.name.clone();
                        start = occurrence.range.start().to_usize();
                        end = occurrence.range.end().to_usize();
                    } else {
                        // a quote, separator, comment or newline between implicit string parts is no name
                        return None;
                    }
                }
            }
        }
        // the cursor at the end of the name is on it
        if offset == end && start < end {
            position.position =
                session.file_mgr()[file.info].offset_to_position(start as u32, session.sync_odoo.encoding);
        }
        // a name of a function is known by its scope alone
        let mut declared_at = None;
        let mut local = None;
        if is_python && !identifier.is_empty() {
            let name_range = TextRange::new(TextSize::new(start as u32), TextSize::new(end as u32));
            let scopes = scopes.as_ref().unwrap();
            let occurrence = scopes
                .at(TextSize::new(start as u32))
                .filter(|occurrence| occurrence.name == identifier && occurrence.range == name_range);
            declared_at = occurrence
                .and_then(|occurrence| scopes.declaration_of_global(occurrence))
                .map(|range| {
                    session.file_mgr()[file.info].offset_to_position(range.start().to_u32(), session.sync_odoo.encoding)
                });
            // an element of `__all__` is what the file binds
            if let Some(occurrence) = occurrence
                && occurrence.kind == NameKind::All
                && let Some(binding) = scopes
                    .binding(occurrence)
                    .and_then(|scope| scopes.binding_of(scope, &identifier))
            {
                position.position = session.file_mgr()[file.info]
                    .offset_to_position(binding.range.start().to_u32(), session.sync_odoo.encoding);
            }
            if let Some(occurrence) = occurrence
                && let Some(scope) = scopes.binding(occurrence)
                && !matches!(scopes.kind(scope), ScopeKind::Module | ScopeKind::Class)
            {
                if !Self::is_editable(session, file_symbol.into()) {
                    return None;
                }
                let range =
                    session.file_mgr()[file.info].text_range_to_range(occurrence.range, session.sync_odoo.encoding);
                let target = Target {
                    name: identifier.clone(),
                    range,
                    keyword: None,
                    model: false,
                    class_models: None,
                    local: Some(scope),
                    xml_id: false,
                    alias: false,
                    position: position.clone(),
                    declared_at: None,
                };
                if !scopes
                    .bound_to(scope, &identifier)
                    .any(|occurrence| occurrence.kind.is_unaliased_import())
                {
                    return Some(target);
                }
                local = Some(target);
            }
        }
        let definitions = ReferenceFeature::definition_sources(
            session,
            file_symbol,
            file.info,
            position.position.line,
            position.position.character,
        )?;
        let symbols: Vec<SymbolKey> = definitions
            .iter()
            .filter_map(|d| match d.source {
                GotoSourceType::SymbolKey(symbol) => Some(symbol),
                _ => None,
            })
            .collect();
        if symbols.is_empty() || !symbols.iter().all(|&symbol| Self::is_editable(session, symbol)) {
            // what a function imports from elsewhere: a name of the function
            return local;
        }
        // an attribute set on a value that may be anything
        if symbols
            .iter()
            .any(|&symbol| Self::is_attribute_of_other(session, symbol))
        {
            return None;
        }
        // a member declared elsewhere too (an override of Odoo's): it cannot be renamed there
        if symbols.iter().any(|&symbol| {
            HierarchyFeature::same_member(session, symbol)
                .iter()
                .any(|&member| !Self::is_editable(session, member))
        }) {
            return None;
        }
        // a model name: the whole string around the cursor, in a data file also the whole text
        let model_names: Vec<String> = symbols
            .iter()
            .filter_map(|&symbol| match symbol {
                SymbolKey::Class(class) => session.st()[class]._model.as_ref().map(|m| m.name.to_string()),
                SymbolKey::XmlRecord(record) => session.st().get_declared_model(record).map(|name| name.to_string()),
                _ => None,
            })
            .collect();
        let model_range: Option<(String, usize, usize)> = if is_python && !model_names.is_empty() {
            let position = TextSize::new(offset as u32);
            py_ast
                .as_ref()
                .and_then(|ast| {
                    let strings = StringIndex::at(ast.get_stmts(), &text, TextRange::new(position, position))?;
                    Self::decoded_model_range_at(&strings, offset, &model_names)
                })
                .or_else(|| Self::quoted_model_range(&text, offset, is_python, &model_names))
        } else {
            Self::quoted_model_range(&text, offset, is_python, &model_names)
        };
        if is_python
            && ((model_range.is_none() && !model_names.is_empty())
                || (model_range.is_some()
                    && text
                        .get(offset..)
                        .is_some_and(|rest| rest.starts_with('\'') || rest.starts_with('"'))))
            && let Some(ast) = py_ast.as_ref()
        {
            let position = TextSize::new(offset as u32);
            if let Some(strings) =
                StringIndex::at(ast.get_stmts(), &text, TextRange::new(position, position))
                && let Some(string) = strings.strings.first()
                && !string.content_cursor_allowed(offset)
            {
                return None;
            }
        }
        let is_xml_id = symbols.iter().any(|symbol| symbol.as_xml_data_key().is_some());
        let names = ReferenceFeature::spelled_names_of(session, &symbols);
        // an XML id may have dashes
        let dashed = names
            .iter()
            .filter(|name| is_xml_id && name.contains('-'))
            .find_map(|name| {
                (offset.saturating_sub(name.len())..=offset)
                    .find(|&from| text.get(from..from + name.len()) == Some(name.as_str()))
                    .map(|from| (from, from + name.len()))
            });
        let (name, start, end, model) = match model_range {
            Some((name, from, to)) => (name, from, to, true),
            None if dashed.is_some() => {
                let (from, to) = dashed.unwrap_or_default();
                (text[from..to].to_string(), from, to, false)
            }
            None if !identifier.is_empty() => (identifier, start, end, false),
            None => return None,
        };
        // a model that an `ir.model` record declares, and no class: its uses are not searched, it is not renamed
        if model && !symbols.iter().any(|&symbol| matches!(symbol, SymbolKey::Class(_))) {
            return None;
        }
        // a CSV file named after the model would go on loading into the model of the old name: files are not renamed
        if model && let Some(path) = Self::csv_of_model(session, &name) {
            session.log_message(
                MessageType::INFO,
                format!("Rename of the model `{name}` refused: {path} loads its records, and is named after it"),
            );
            return None;
        }
        // Only the name of the symbol is renamed, not another word of what leads to it: the module of an XML id, a part
        // of the name of a model, `CDATA`. (In Python a name may be another one: `import a as b`.)
        if !model {
            if (!is_python || is_xml_id) && !names.contains(&name) {
                return None;
            }
            // a module is its file
            if symbols.iter().any(|&symbol| {
                !matches!(symbol.typ(), SymType::CLASS | SymType::FUNCTION | SymType::VARIABLE)
                    && symbol.as_xml_data_key().is_none()
                    && session.st().name(symbol).as_str() == name
            }) {
                return None;
            }
            // the module of an XML id, also when the id has its name
            if is_xml_id && text[end..].starts_with('.') {
                return None;
            }
            // Python names an XML id with its module: another string that is spelled alike is none
            // (`values['group_x']`)
            if is_xml_id && is_python && !text[..start].ends_with('.') {
                return None;
            }
        }
        let range = session.file_mgr()[file.info].text_range_to_range(
            ruff_text_size::TextRange::new(
                ruff_text_size::TextSize::new(start as u32),
                ruff_text_size::TextSize::new(end as u32),
            ),
            session.sync_odoo.encoding,
        );
        let is_class = !model && symbols.iter().all(|symbol| symbol.typ() == SymType::CLASS);
        // a name that an import gives another one (`from m import Order as O`), also when it is bound otherwise too
        // (`except ImportError: O = None`)
        let renamed_import = symbols.iter().any(|&symbol| match symbol {
            SymbolKey::Class(_) | SymbolKey::Function(_) | SymbolKey::Variable(_) | SymbolKey::File(_) => {
                session.st().name(symbol).as_str() != name
            }
            _ => false,
        });
        let alias = !model && is_python && (!names.contains(&name) || renamed_import);
        Some(Target {
            name,
            range,
            keyword: None,
            model,
            class_models: is_class.then_some(model_names),
            local: None,
            xml_id: is_xml_id,
            alias,
            position,
            declared_at,
        })
    }

    /// The model name whose decoded string literal (also escaped or across implicit parts) contains the cursor,
    /// with the raw span it maps to.
    fn decoded_model_range_at(
        strings: &StringIndex,
        offset: usize,
        models: &[String],
    ) -> Option<(String, usize, usize)> {
        let offset_size = TextSize::new(offset as u32);
        for string in strings.strings.iter() {
            if !(string.range.start() <= offset_size && offset_size <= string.range.end()) {
                continue;
            }
            let Some(model) = models.iter().find(|model| model.as_str() == string.value.as_str()) else {
                continue;
            };
            if string.value.is_empty() {
                continue;
            }
            let Some(raw_span) = string.raw_span(0, string.value.len()) else {
                continue;
            };
            if string.decoded_cursor_valid(0, string.value.len(), raw_span, offset) {
                return Some((model.clone(), raw_span.start().to_usize(), raw_span.end().to_usize()));
            }
        }
        None
    }

    /// A CSV file in the data or the demo data of a loaded module that loads records of `model`.
    fn csv_of_model(session: &SessionInfo, model: &str) -> Option<String> {
        let st = session.st();
        ReferenceFeature::loaded_modules(session)
            .into_iter()
            .flat_map(|module| st[module].data_file_symbols().keys())
            .find(|path| {
                let path = std::path::Path::new(path.as_str());
                path.extension().is_some_and(|extension| extension == "csv")
                    && path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .is_some_and(|stem| csv_model_name(stem) == model)
            })
            .cloned()
    }

    /// Whether the attribute is one set on a value of a class that is not of the workspace: all values of the class
    /// have it then, also those that are something else (`Any`) or that give it to another object (a `Form` of Odoo's
    /// tests).
    fn is_attribute_of_other(session: &SessionInfo, symbol: SymbolKey) -> bool {
        let SymbolKey::Variable(variable) = symbol else {
            return false;
        };
        session
            .st()
            .ext_symbol_target(variable)
            .is_some_and(|target| matches!(target, SymbolKey::Class(_)) && !Self::is_editable(session, target))
    }

    /// Only what the workspace declares (or a file opened on its own): not Python, not a library, not Odoo itself.
    fn is_editable(session: &SessionInfo, symbol: SymbolKey) -> bool {
        let Some(file) = session.st().get_file(symbol) else {
            return false;
        };
        let entry = session.st().get_entry(file);
        let typ = session.ep_mgr()[entry].typ();
        !session.st().is_external(file.into())
            && (session.st().in_workspace(file.into())
                || matches!(typ, EntryPointType::CUSTOM | EntryPointType::UNTITLED))
    }

    /// A file of the workspace, the one the rename starts from, or one opened on its own.
    fn is_editable_file(session: &SessionInfo, uri: &Uri, from: &Uri) -> bool {
        if uri == from {
            return true;
        }
        let path = FileMgr::uri2pathname(uri.as_str());
        session.file_mgr().is_in_workspace(&path)
            || FileMgr::is_untitled(&path)
            || session.sync_odoo.opened_files.contains(&path)
            || session
                .ep_mgr()
                .custom_entry_points()
                .iter()
                .any(|&entry| session.ep_mgr()[entry].path() == path)
    }

    /// Whether the reference of a class named `name` at `range` is another name of it: its model in a string, an XML or
    /// a CSV value, also inside an expression (`self.env['note.note']`). For Python strings the decoded literal value
    /// is compared to the model names.
    fn names_model(
        file: &IndexedText,
        strings: Option<&StringIndex>,
        range: Range,
        name: &str,
        models: &[String],
        path: &str,
        encoding: PositionEncoding,
    ) -> bool {
        if models.is_empty() {
            return false;
        }
        if !Self::is_python_source(path) {
            return true;
        }
        let offset = |position| file.offset(position, encoding).to_usize();
        let (from, to) = (offset(range.start), offset(range.end));
        let raw = TextRange::new(TextSize::new(from as u32), TextSize::new(to as u32));
        Self::names_model_range(&file.text, strings, raw, name, models)
    }

    /// The model name spelled at `offset` in a string on its line, or the dotted name around it in a data file.
    fn quoted_model_range(
        text: &str,
        offset: usize,
        is_python: bool,
        models: &[String],
    ) -> Option<(String, usize, usize)> {
        Self::quoted_around(text, offset)
            .into_iter()
            .chain((!is_python).then(|| word_around(text, offset, |c| is_name_char(c) || c == '.')))
            .find_map(|(from, to)| {
                let slice = text.get(from..to)?;
                models
                    .iter()
                    .find(|model| model.as_str() == slice)
                    .map(|model| (model.clone(), from, to))
            })
    }

    /// The content of the string literal around `offset`, on its line.
    fn quoted_around(text: &str, offset: usize) -> Vec<(usize, usize)> {
        let line_start = text[..offset.min(text.len())].rfind('\n').map_or(0, |i| i + 1);
        let line_end = text[offset.min(text.len())..]
            .find('\n')
            .map_or(text.len(), |i| offset + i);
        let line = &text[line_start..line_end];
        let at = offset - line_start;
        ['\'', '"']
            .into_iter()
            .filter_map(|quote| {
                let (before, after) = (line[..at].rfind(quote)?, line[at..].find(quote)?);
                Some((line_start + before + 1, line_start + at + after))
            })
            .collect()
    }

    /// The range of `name` in the reference at `range`: the reference itself, the inside of its
    /// quotes, or the segment of a dotted path (`'partner_id.name'`). `None` when it is not there. Positions are
    /// counted in the units the client asked for (`encoding`), the text searched in bytes.
    fn name_range(
        file: &IndexedText,
        range: Range,
        name: &str,
        model: bool,
        encoding: PositionEncoding,
    ) -> Option<Range> {
        let offset = |position| file.offset(position, encoding).to_usize();
        let (from, to) = (offset(range.start), offset(range.end));
        let slice = file.text.get(from..to)?;
        let at = |start: usize| {
            let start = TextSize::new((from + start) as u32);
            file.range(TextRange::at(start, TextSize::of(name)), encoding)
        };
        if slice == name {
            return Some(range);
        }
        let inner = slice.trim_matches(['\'', '"']);
        let quote = slice.len() - slice.trim_start_matches(['\'', '"']).len();
        if inner == name {
            return Some(at(quote));
        }
        // the text of a field, `<![CDATA[res.partner]]>`
        if let Some(text) = slice
            .strip_prefix("<![CDATA[")
            .and_then(|text| text.strip_suffix("]]>"))
            && text.trim() == name
        {
            return Some(at("<![CDATA[".len() + text.len() - text.trim_start().len()));
        }
        if !model {
            // `obj.name` (an attribute expression), `'partner_id.name'` (a field path): the last
            // whole-word occurrence
            if let Some(index) = word_indices(slice, name).last() {
                return Some(at(index));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::RenameFeature;

    fn name(new_name: &str) -> bool {
        RenameFeature::is_valid_new_name(new_name, false, false)
    }

    fn model(new_name: &str) -> bool {
        RenameFeature::is_valid_new_name(new_name, true, false)
    }

    fn xml_id(new_name: &str) -> bool {
        RenameFeature::is_valid_new_name(new_name, false, true)
    }

    #[test]
    fn python_name_is_an_identifier_that_is_no_keyword() {
        assert!(name("total_2"));
        assert!(name("_x"));
        assert!(name("сума"));
        assert!(!name("class"));
        assert!(!name("import"));
        assert!(!name("not valid"));
        assert!(!name("2x"));
        assert!(!name(""));
        assert!(!name("a.b"));
        assert!(!name("a-b"));
    }

    #[test]
    fn python_name_follows_xid_and_not_alphanumeric() {
        // alphanumeric for Rust, but no XID_Start / XID_Continue: `'a²'.isidentifier()` is False
        assert!(!name("a\u{b2}"));
        assert!(!name("a\u{2460}"));
        assert!(!name("\u{24b6}"));
        // not alphanumeric, but XID_Continue: a combining mark, the middle dot, a connector
        assert!(name("a\u{301}"));
        assert!(name("a\u{b7}b"));
        assert!(name("a\u{203f}b"));
        // XID_Continue only, not at the start
        assert!(!name("\u{301}a"));
    }

    #[test]
    fn model_name_parts_may_be_keywords() {
        assert!(model("res.partner"));
        assert!(model("partner"));
        assert!(model("base_import.import"));
        assert!(model("stock.return.picking"));
        assert!(model("import"));
        assert!(!model("sale.order.2"));
        assert!(!model("sale..order"));
        assert!(!model("sale.order."));
        assert!(!model(".sale"));
        assert!(!model(""));
        assert!(!model("sale order"));
    }

    #[test]
    fn xml_id_may_be_a_keyword_and_have_dashes() {
        assert!(xml_id("import"));
        assert!(xml_id("class"));
        assert!(xml_id("view_partner_form"));
        assert!(xml_id("view-partner-form"));
        assert!(!xml_id("2view"));
        assert!(!xml_id(""));
        assert!(!xml_id("module.view"));
        assert!(!xml_id("view form"));
    }
}
