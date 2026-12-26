use oxc::{allocator::Allocator, diagnostics::OxcDiagnostic, parser::Parser, semantic::{Semantic, SemanticBuilder}, span::{SourceType, Span}};
use oxc_linter::{ContextSubHost, ContextSubHostOptions, Message, ModuleRecord};
use crate::core::js_lint::{JsLint, JsLintSetup};
use oxc::syntax::module_record::{ExportExportName, ExportImportName, ImportImportName, ModuleRecord as JsModuleRecord};
use ruff_python_ast::{Expr, ModModule, PySourceType, token::{TokenKind, Tokens}};
use ruff_python_parser::Parsed;
use lsp_types::{DiagnosticSeverity, MessageType, NumberOrString, Position, PublishDiagnosticsParams, Range, TextDocumentContentChangeEvent, Uri};
use lsp_types::notification::{Notification, PublishDiagnostics};
use ruff_source_file::{LineIndex, OneIndexed, PositionEncoding, SourceLocation};
use rustc_hash::FxHasher;
use slotmap::{SlotMap, new_key_type};
use tracing::{debug, error, warn};
use std::path::Path;
use crate::core::{diagnostics::{Diag, create_diag}, js_arch_builder::{ImportSource, JsDeclaration, JsExportKind, JsImportKind, span_to_range}};
use crate::core::js_arch_builder::ComponentDescriptor;
use std::hash::{Hash, Hasher};
use std::str::FromStr;
use std::sync::{atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering}, Arc, OnceLock};
use std::cell::{Cell, OnceCell, RefCell};
use crate::utils::{HashMap, HashSet};
use crate::core::{config::{DiagnosticFilter, DiagnosticFilterPathType}, js_arch_builder, js_registry, js_utils};
use crate::core::diagnostics::{DiagnosticCode, DiagnosticSetting};
use crate::core::js_last_good::TextEdit;
use crate::core::text_document::TextDocument;
use crate::features::node_index_ast::IndexedModule;
use crate::core::symbols::symbol_keys::SourceFileKey;
use crate::threads::SessionInfo;
use crate::utils::PathSanitizer;
use crate::S;
use crate::constants::*;
use ruff_text_size::{Ranged, TextRange, TextSize};
use percent_encoding::{AsciiSet, CONTROLS};

use super::odoo::SyncOdoo;

// Global static for legacy UNC path detection
pub static LEGACY_UNC_PATHS: OnceLock<AtomicBool> = OnceLock::new();

pub fn legacy_unc_paths() -> &'static AtomicBool {
    LEGACY_UNC_PATHS.get_or_init(|| AtomicBool::new(false))
}

#[derive(Debug, PartialEq, Clone)]
pub enum NoqaInfo {
    None,
    All,
    Codes(Vec<String>),
}

/// The names other linters give to checks that are ours too: an unused import, an unused variable.
const CODES_OF_LINTERS: [(&str, &str); 2] = [("F401", "OLS02003"), ("F841", "OLS02004")];

impl NoqaInfo {
    /// Whether it silences the reports of `code`, by that code or by the one other linters have for the check.
    pub fn silences(&self, code: &str) -> bool {
        match self {
            NoqaInfo::None => false,
            NoqaInfo::All => true,
            NoqaInfo::Codes(codes) => codes.iter().any(|c| c == code || CODES_OF_LINTERS.contains(&(c.as_str(), code))),
        }
    }

    /// The directive of a comment of a line: `# noqa`, `# noqa: F401, E501 - why`, `# type: ignore # NOQA`,
    /// `# odools: noqa`. The codes are the words of capital letters followed by digits; without any, all is silenced.
    fn of_comment(comment: &str) -> Option<NoqaInfo> {
        Self::directives(comment, |words| {
            words.strip_prefix("odools").and_then(|rest| rest.trim_start().strip_prefix(':')).map_or(words, str::trim_start)
        })
    }

    /// The directive of a comment that other linters read for the whole file: `# ruff: noqa: F401`, `# flake8: noqa`.
    /// It is about their checks, of which only the unused names are ours too.
    fn of_file_comment(comment: &str) -> Option<NoqaInfo> {
        let noqa = Self::directives(comment, |words| {
            words.strip_prefix("ruff").or_else(|| words.strip_prefix("flake8"))
                .and_then(|rest| rest.trim_start().strip_prefix(':')).map_or("", str::trim_start)
        })?;
        let codes: Vec<String> = CODES_OF_LINTERS.iter().filter(|(_, ours)| noqa.silences(ours)).map(|(theirs, _)| theirs.to_string()).collect();
        (!codes.is_empty()).then_some(NoqaInfo::Codes(codes))
    }

    /// `after_prefix` gives what must start with `noqa` in the lower case text of a part of the comment.
    fn directives(comment: &str, after_prefix: impl Fn(&str) -> &str) -> Option<NoqaInfo> {
        let found: Vec<NoqaInfo> = comment.split('#').filter_map(|part| {
            let lower = part.trim_start().to_ascii_lowercase();
            let rest = after_prefix(&lower).strip_prefix("noqa")?;
            if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                return None;
            }
            let codes: Vec<String> = part[part.len() - rest.len()..]
                .split(|c: char| !c.is_alphanumeric())
                .filter(|word| {
                    let digits = word.trim_start_matches(|c: char| c.is_ascii_uppercase());
                    digits.len() < word.len() && !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
                })
                .map(str::to_string)
                .collect();
            Some(if codes.is_empty() { NoqaInfo::All } else { NoqaInfo::Codes(codes) })
        }).collect();
        (!found.is_empty()).then(|| combine_noqa_info(&found))
    }
}

pub fn combine_noqa_info(noqas: &[NoqaInfo]) -> NoqaInfo {
    let mut codes = HashSet::default();
    for noqa in noqas.iter() {
        match noqa {
            NoqaInfo::None => {},
            NoqaInfo::All => {
                return NoqaInfo::All;
            }
            NoqaInfo::Codes(c) => {
                codes.extend(c.iter().cloned());
            }
        }
    }
    NoqaInfo::Codes(codes.iter().cloned().collect())
}

/// Result of scanning a parsed module's comment tokens. See [`scan_noqa`].
struct NoqaScan {
    pub blocs: HashMap<u32, NoqaInfo>,
    pub lines: HashMap<u32, NoqaInfo>,
    pub test_comments: Vec<(u32, Vec<String>)>,
}


/// Whether the nearest `jsconfig.json` (else `tsconfig.json`) above the file at `path`, with the files it `extends`, sets
/// `strict`, `noImplicitAny` or `strictNullChecks`: the user asked for the strict family of TypeScript
fn user_sets_strictness(path: &str) -> bool {
    fn sets(config: &std::path::Path, depth: usize) -> bool {
        let Some(json) = std::fs::read_to_string(config).ok().and_then(|text| crate::core::js_lint::parse_json(&text)) else { return false };
        let options = json.get("compilerOptions");
        if ["strict", "noImplicitAny", "strictNullChecks"].iter().any(|key| options.and_then(|o| o.get(*key)).and_then(|v| v.as_bool()) == Some(true)) {
            return true;
        }
        let Some(parent) = json.get("extends").and_then(|v| v.as_str()).filter(|_| depth < 4) else { return false };
        // a package name is not read: only a path of the project
        if !parent.starts_with('.') {
            return false;
        }
        let mut next = config.parent().unwrap_or(std::path::Path::new("")).join(parent);
        if next.extension().is_none() {
            next.set_extension("json");
        }
        sets(&next, depth + 1)
    }
    let mut dir = std::path::Path::new(path).parent();
    while let Some(current) = dir {
        for name in ["jsconfig.json", "tsconfig.json"] {
            let config = current.join(name);
            if config.is_file() {
                return sets(&config, 0);
            }
        }
        dir = current.parent();
    }
    false
}

/// Select the ruff [`PySourceType`] for a path by extension: `.pyi` → stub,
/// `.ipynb` → notebook, everything else → regular Python.
pub fn python_source_type(path: &str) -> PySourceType {
    if path.ends_with(".pyi") {
        PySourceType::Stub
    } else if path.ends_with(".ipynb") {
        PySourceType::Ipynb
    } else {
        PySourceType::Python
    }
}

/// Parsed product of a Python source: its indexed AST plus the noqa/`# OLS`
/// directives scanned from its comments. See [`parse_python`].
#[derive(Debug)]
pub struct ParsedPython {
    pub indexed_module: Arc<IndexedModule>,
    pub noqas_blocs: HashMap<u32, NoqaInfo>,
    pub noqas_lines: HashMap<u32, NoqaInfo>,
    pub diag_test_comments: Vec<(u32, Vec<String>)>,
}

/// Parse `text_document` as Python and, unless `is_external`, scan its comments
/// for noqa/`# OLS` directives.
/// Shared by the build thread ([`FileInfo::_build_ast`]) and the pre-parse
/// workers ([`crate::core::pre_parser`])
pub fn parse_python(
    text_document: &TextDocument,
    source_type: PySourceType,
    encoding: PositionEncoding,
    test_mode: bool,
    skip_noqa_scan: bool,
) -> ParsedPython {
    let parsed = ruff_python_parser::parse_unchecked_source(text_document.contents(), source_type);
    // External files skip the noqa scan: their diagnostics are never published.
    let (noqas_blocs, noqas_lines, diag_test_comments) = if skip_noqa_scan {
        (HashMap::default(), HashMap::default(), Vec::new())
    } else {
        let scan = FileInfo::scan_noqa(&parsed, text_document.contents(), text_document, encoding, test_mode);
        (scan.blocs, scan.lines, scan.test_comments)
    };
    ParsedPython {
        indexed_module: IndexedModule::new(parsed),
        noqas_blocs,
        noqas_lines,
        diag_test_comments,
    }
}

/// Parsed product of a JS source: the OWL data extracted from it, the module
/// specifiers it imports, and its OXC diagnostics, already in LSP form. See [`parse_js`].
#[derive(Debug, Default)]
pub struct ParsedJs {
    pub component_descriptors: Vec<ComponentDescriptor>,
    /// The maps `components` this file gives to classes it imports (see [`js_arch_builder::ForeignMap`]).
    pub foreign_maps: Vec<js_arch_builder::ForeignMap>,
    /// Named declarations, for workspace symbols.
    pub decls: Vec<JsDeclaration>,
    /// The templates the file registers at run time (`templates: {...}`).
    pub inline_templates: Vec<String>,
    pub imports: Vec<JsImport>,
    pub reexports: Vec<String>,
    pub syntax_diagnostics: Vec<OxcDiagnostic>,
    pub lint_diagnostics: Vec<OxcDiagnostic>,
    pub has_exports: bool,
    pub interface: JsModuleInterface,
    /// The parser gave up (`ParserReturn::fatal_error`): the program is empty. The index keeps the records of the last
    /// text that gave a program ([`crate::core::js_last_good`]). A syntax error that the parser recovers from is not fatal.
    pub fatal: bool,
    /// The registry keys the file registers and uses ([`crate::core::js_registry`])
    pub registry: crate::core::js_registry::JsRegistryFile,
    /// The patches of the file and its classes ([`crate::core::js_patches`])
    pub patches: crate::core::js_patches::JsPatchFile,
    /// The props and the components of its classes ([`crate::core::js_components`])
    pub components: crate::core::js_components::JsComponentFile,
}

impl ParsedJs {
    /// default implies `has_exports: false`
    /// It's not an odoo js module, nothing can import from it.
    fn not_an_odoo_module() -> Self {
        Self::default()
    }
}

pub(crate) struct ParsedJsImports {
    pub(crate) imports: Vec<JsImport>,
    pub(crate) reexports: Vec<String>,
    pub(crate) exports: HashMap<String, JsExportKind>,
    pub(crate) import_bindings: HashMap<String, ImportSource>,
    pub(crate) interface: JsModuleInterface,
}

/// Stack size for JS parsing threads, sized for OXC recursive descent on minified libs.
pub const JS_PARSE_STACK_SIZE: usize = 8 * 1024 * 1024;

/// Parse `contents` as JS: OXC parse + semantic analysis + linter, plus the OWL
/// template refs and component descriptors [`js_arch_builder::visit_file`] extracts.
/// Vendored libs (`/static/lib/`) are cut short: one without an `@odoo-module` header is not
/// parsed at all, one with a header stops after the parse (no diagnostics). A `lib/` directory
/// deeper under `static/` (`static/src/lib/`, `.../test/lib/`) holds vendored code too: its files
/// are modules as any file of `static/src` (Odoo transpiles them), but stop after the parse as well.
/// Shared by the build thread ([`FileInfo::build_js_ast`]) and the pre-parse workers
/// ([`crate::core::pre_parser`]).
///
/// The lint rules are those of the file's config, resolved by `lint` (see [`crate::core::js_lint`]).
///
/// Everything session-dependent is left to the caller — see [`FileInfo::apply_parsed_js`].
pub fn parse_js(contents: &str, path: &str, lint: &JsLint) -> ParsedJs {
    // Recursive-descent parse/semantic can overflow the default stack on deeply-nested
    // ASTs (e.g. minified JS). Run on a dedicated thread with a known-large stack.
    // Callers already on such a stack (pre-parse workers) skip this and call parse_js_inner.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(JS_PARSE_STACK_SIZE)
            .spawn_scoped(scope, || parse_js_inner(contents, path, lint))
            .expect("failed to spawn JS parsing thread")
            .join()
            .unwrap_or_default()
    })
}

/// The body of [`parse_js`], without the stack-headroom thread. Only call from a
/// thread that already has at least [`JS_PARSE_STACK_SIZE`] of stack.
pub fn parse_js_inner(contents: &str, path: &str, lint: &JsLint) -> ParsedJs {
    let is_lib = path.contains("/static/lib/");
    // Mirrors `is_odoo_module` (`odoo/tools/js_transpiler.py`): a header decides (`ignore` skips the file),
    // without one only a `static/lib` file is skipped
    let should_skip = match js_utils::parse_module_header(contents) {
        Some(header) => header.ignore,
        None => is_lib,
    };
    if should_skip {
        // the skipped file still tells that it is ignored (`js_validator`)
        let mut skipped = ParsedJs::not_an_odoo_module();
        skipped.interface.read_header(contents);
        return skipped;
    }
    let is_vendored = is_lib || js_utils::is_vendored_path(path);
    let os_path = std::path::Path::new(path);
    let source_type = SourceType::from_path(os_path).unwrap_or_default();
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, contents, source_type).parse();
    let fatal = ret.fatal_error;
    let mut syntax_diagnostics: Vec<OxcDiagnostic> = ret.diagnostics.into_vec();
    let parser_module_record = ret.module_record;

    let ParsedJsImports { imports, reexports, exports, import_bindings, mut interface } =
        FileInfo::collect_js_imports(&parser_module_record);
    interface.read_header(contents);
    interface.syntax_error = !syntax_diagnostics.is_empty();

    let program = allocator.alloc(ret.program);
    let block_comments: Vec<&str> = program.comments.iter()
        .filter(|comment| comment.is_block())
        .map(|comment| comment.content_span().source_text(contents))
        .collect();
    let config_comments: Vec<&str> = block_comments.iter()
        .copied()
        .filter(|comment| comment.trim_start().starts_with("eslint"))
        .collect();
    let declared_globals = js_utils::declared_globals(block_comments.iter().copied());
    let private_identifiers = js_utils::private_identifiers(program);
    let private_identifiers_off = if private_identifiers.is_empty() {
        vec![]
    } else {
        js_utils::disabled_ranges(
            program.comments.iter().map(|comment| (comment.content_span().source_text(contents), comment.is_block(), comment.span)),
            contents,
            "no-restricted-syntax",
        )
    };
    // a report about the mark is at the start of the file: a comment there turns it off
    let mark_report_off = program.comments.iter().any(|comment| js_utils::disables_at_start(
        comment.content_span().source_text(contents), comment.is_block(), comment.span.start, contents, "unicode-bom"));

    // Collect template references, component descriptors and declarations before
    // semantic analysis
    let (component_descriptors, decls, inline_templates) = js_arch_builder::visit_file(program, path, &exports, &import_bindings);
    let foreign_maps = if is_vendored { vec![] } else { js_arch_builder::foreign_component_maps(program, &import_bindings) };
    // Vendored libraries are kept out of workspace symbols for the same reason they
    // are kept out of OXC diagnostics: they are not the user's code, and many are minified.
    let decls = if is_vendored { vec![] } else { decls };
    let registry = js_registry::extract(program, contents, &exports, &import_bindings);
    let patches = if is_vendored { Default::default() } else { crate::core::js_patches::extract(program, contents, &exports, &import_bindings, &reexports) };
    let components = if is_vendored { Default::default() } else { crate::core::js_components::extract(program, contents, &exports, &import_bindings) };
    let has_exports = !parser_module_record.local_export_entries.is_empty()
        || !parser_module_record.indirect_export_entries.is_empty()
        || !parser_module_record.star_export_entries.is_empty();

    // Semantic analysis and the linter exist only to produce diagnostics: those of a `static/lib` file are dropped
    if is_lib || !syntax_diagnostics.is_empty() {
        return ParsedJs { component_descriptors, foreign_maps, decls, inline_templates, imports, reexports, has_exports, syntax_diagnostics, lint_diagnostics: vec![], interface, fatal, registry, patches, components };
    }

    // Look for more synxtax errors
    let semantic_ret = SemanticBuilder::new_linter().build(program);
    syntax_diagnostics.extend(semantic_ret.diagnostics);

    // Any other `lib/` directory is loaded as a module: the errors that stop it from loading are reported (a
    // redeclaration, a `break` outside a loop), but it is not linted
    if is_vendored || !syntax_diagnostics.is_empty() {
        return ParsedJs { component_descriptors, foreign_maps, decls, inline_templates, imports, reexports, has_exports, syntax_diagnostics, lint_diagnostics: vec![], interface, fatal, registry, patches, components };
    }
    // Look for semantic errors
    let semantic = semantic_ret.semantic;
    // The linter of the file's config (built once per config, see `js_lint`)
    let setup = lint.setup_for(os_path);
    if setup.ignores(os_path) {
        return ParsedJs { component_descriptors, foreign_maps, decls, inline_templates, imports, reexports, has_exports, syntax_diagnostics, lint_diagnostics: vec![], interface, fatal, registry, patches, components };
    }
    let rules_off = setup.rules_off(config_comments.into_iter());
    let mut messages = lint_js(os_path, &allocator, semantic, &parser_module_record, &setup);
    if crate::utils::has_byte_order_mark(os_path) {
        // `contents` is without the mark: the rule about it reads it with the mark
        let is_about_mark = |message: &Message| message.error.code.number.as_deref() == Some("unicode-bom");
        messages.retain(|message| !is_about_mark(message));
        let marked = Parser::new(&allocator, allocator.alloc_str(&format!("\u{feff}{contents}")), source_type).parse();
        let semantic = SemanticBuilder::new_linter().build(allocator.alloc(marked.program)).semantic;
        messages.extend(lint_js(os_path, &allocator, semantic, &marked.module_record, &setup).into_iter().filter(is_about_mark));
    }
    if mark_report_off && setup.disable_directives {
        messages.retain(|message| message.error.code.number.as_deref() != Some("unicode-bom"));
    }
    let mut lint_diagnostics: Vec<OxcDiagnostic> = messages.into_iter().map(|m| m.error)
        .filter(|diagnostic| !js_utils::is_rule_off(diagnostic, &rules_off))
        .filter(|diagnostic| !js_utils::is_declared_global(diagnostic, contents, &declared_globals))
        .filter(|diagnostic| !js_utils::copies_live_collection(diagnostic, contents) && !js_utils::constructor_returns_object(diagnostic, contents))
        .collect();
    if let Some(severity) = setup.private_identifier() {
        let reported: Vec<Span> = private_identifiers
            .into_iter()
            .filter(|span| {
                !setup.disable_directives
                    || !private_identifiers_off.iter().any(|&(from, to)| from <= span.start && span.start < to)
            })
            .collect();
        lint_diagnostics.extend(
            js_utils::private_identifier_diagnostics(&reported, severity)
                .into_iter()
                .filter(|diagnostic| !js_utils::is_rule_off(diagnostic, &rules_off)),
        );
    }

    ParsedJs { component_descriptors, foreign_maps, decls, inline_templates, imports, reexports, has_exports, syntax_diagnostics, lint_diagnostics, interface, fatal, registry, patches, components }
}

/// What the linter of `setup` says of a file.
fn lint_js<'a>(path: &Path, allocator: &'a Allocator, semantic: Semantic<'a>, record: &JsModuleRecord<'a>, setup: &JsLintSetup) -> Vec<Message> {
    let module_record = Arc::new(ModuleRecord::new(path, record, &semantic));
    let mut options = ContextSubHostOptions::default();
    options.respect_eslint_disable_directives = setup.disable_directives;
    setup.linter().run(path, vec![ContextSubHost::new(semantic, module_record, 0, options)], allocator)
}

/// One module specifier as written by a JS file, and where it is written. A specifier
/// requested by several statements yields one entry per statement.
#[derive(Debug, Clone)]
pub struct JsImport {
    /// The specifier verbatim, e.g. `@mail/core/store`, `./state` or `luxon`.
    pub specifier: String,
    /// Byte range of the specifier's string literal, quotes included.
    pub range: TextRange,
}

/// A name a JS file imports from another module: `import { a }`, `import a` (`default`), or
/// `export { a } from`.
#[derive(Debug, Clone)]
pub struct JsNamedImport {
    /// The module specifier verbatim.
    pub specifier: String,
    /// The name asked of the module (`default` for a default import).
    pub name: String,
    /// Byte range of the name as written (of `a` in `import a`).
    pub range: TextRange,
}

/// What a JS file imports by name and defines, for the import checks of
/// [`crate::core::js_validator`].
#[derive(Debug, Clone, Default)]
pub struct JsModuleInterface {
    /// The names it imports, in source order, one per name as written.
    pub named_imports: Vec<JsNamedImport>,
    /// The names it exports (`default` included), re-exports by name included.
    pub export_names: HashSet<String>,
    /// It has an `export * from`, which exports names it does not list.
    pub has_star_export: bool,
    /// `@odoo-module ignore`: Odoo does not make it a module.
    pub ignored: bool,
    /// It does not parse: its imports and exports may be cut short.
    pub syntax_error: bool,
    /// The module names it defines for Odoo's loader besides the one of its path: the `alias=` of
    /// its `@odoo-module` header, the names of its `odoo.define("name", ...)` calls.
    pub defined_names: Vec<String>,
}

/// `odoo.define("name"` / `odoo.define('name'`.
static ODOO_DEFINE_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"odoo\.define\(\s*["']([^"']+)["']"#).unwrap());

impl JsModuleInterface {
    /// Fill [`Self::ignored`] and [`Self::defined_names`] from the file's text.
    pub(crate) fn read_header(&mut self, contents: &str) {
        if let Some(header) = js_utils::parse_module_header(contents) {
            self.ignored = header.ignore;
            self.defined_names.extend(header.alias);
        }
        if contents.contains("odoo.define(") {
            self.defined_names.extend(ODOO_DEFINE_RE.captures_iter(contents).map(|c| c[1].to_string()));
        }
    }
}

#[derive(Debug, Clone)]
pub struct JsAst {
    /// Named declarations of this JS file, for workspace symbols.
    pub js_decls: Vec<JsDeclaration>,
    /// The templates the file registers at run time (`templates: {...}` of a test helper).
    pub inline_templates: Vec<String>,
    /// Every module specifier this JS file imports from, verbatim as written (incl.
    /// bare `import "x"` and `export … from`), in source order.
    pub js_imports: Vec<JsImport>,
    /// The specifiers of [`Self::js_imports`] reached through a re-export — tracked apart as
    /// one of the two type-propagating edges of `core::js_import_graph`.
    pub js_reexports: Vec<String>,
    /// Whether the file has anything importable
    pub has_exports: bool,
    /// The names it imports and exports, for the import checks.
    pub interface: JsModuleInterface,
}

#[derive(Debug, Clone)]
pub enum Ast {
    Pending,
    PythonAst(Arc<IndexedModule>),
    XmlAst,
    CsvAst,
    JsAst(JsAst),
    /// A gettext catalogue (`.po`/`.pot`), whose text is read by `po_navigation`.
    PoAst,
}

impl Ast {
    /// The Python AST, if this is one. Clone the `Arc` to keep it across `&mut SessionInfo` calls
    pub fn as_py_ast(&self) -> Option<&Arc<IndexedModule>> {
        match self {
            Ast::PythonAst(py_ast) => Some(py_ast),
            _ => None,
        }
    }
    pub fn is_built(&self) -> bool {
        !matches!(self, Ast::Pending)
    }
    /// Read the AST kind for matching on type only without cloning
    pub fn kind(&self) -> AstKind {
        match self {
            Ast::Pending => AstKind::Pending,
            Ast::PythonAst(_) => AstKind::PythonAst,
            Ast::XmlAst => AstKind::XmlAst,
            Ast::CsvAst => AstKind::CsvAst,
            Ast::JsAst(_) => AstKind::JsAst,
            Ast::PoAst => AstKind::PoAst,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AstKind {
    Pending,
    PythonAst,
    XmlAst,
    CsvAst,
    JsAst,
    PoAst,
}

/// Holds the text document of a [`FileInfo`] and its AST
#[derive(Debug, Clone)]
pub struct FileInfoAst {
    /// Hash of the text the AST was built from (0 when there is no AST to compare)
    pub text_hash: u64,
    /// Hash of the content the file was last indexed with ([`FileInfo::update`]): not changed by an
    /// eviction or by [`FileInfo::prepare_ast`], so an update brings new content only if it differs from it.
    indexed_hash: u64,
    /// Read through [`FileInfo::text_document`], which reloads an evicted text from disk.
    text_document: OnceCell<TextDocument>,
    pub ast: Ast,
}

#[derive(Debug, Clone)]
pub struct FileInfo {
    pub version: Option<i32>,
    pub uri: String,
    pub valid: bool, // indicates if the file contains syntax error or not
    pub opened: bool,
    need_push: bool,
    pub file_info_ast: FileInfoAst,
    diagnostics: HashMap<DiagnosticSource, Vec<Diag>>,
    pub noqas_blocs: HashMap<u32, NoqaInfo>,
    noqas_lines: HashMap<u32, NoqaInfo>,
    /// the hash of the text its validation diagnostics are of. None if it was not validated, or if what it uses changed
    /// since: only of a closed file out of the workspace, that is validated again when it is opened
    pub validated_hash: Option<u64>,
    diagnostic_filters: Vec<DiagnosticFilter>,

    pub diag_test_comments: Vec<(u32, Vec<String>)>, //for tests: line and list of codes
    /// Logical time of the last access, for the LRU eviction of cached ASTs/texts.
    last_used: Cell<u64>,
    /// Values of the type aliases of the current text looked up so far, by the range of their name
    /// (see [`Self::alias_value`]).
    alias_values: RefCell<HashMap<TextRange, Option<Expr>>>,
}

/// The text before an edit and its diagnostics (see [`FileInfo::diagnostics_before_edit`])
#[derive(Debug, Default)]
pub struct DiagnosticsBeforeEdit {
    text: String,
    /// Without the syntax errors: the parse of the new text gives them at once
    reports: Vec<Diag>,
    /// The text had a syntax error
    syntax_error: bool,
}

/// Monotonic clock for [`FileInfo::touch`].
static FILE_ACCESS_TICK: AtomicU64 = AtomicU64::new(1);
/// Estimated bytes of evictable ASTs/texts loaded since the last budget scan; lets
/// [`FileMgr::enforce_ast_budget`] skip the scan when little was loaded.
static AST_BYTES_SINCE_SCAN: AtomicUsize = AtomicUsize::new(0);
/// Measured on Odoo 20.0 with ruff 0.17: 582 MB of `IndexedModule`s for 62.5 MB of
/// Python source, i.e. ~9.3 bytes of AST (nodes, tokens, node index) per source byte.
const AST_BYTES_PER_SOURCE_BYTE: usize = 10;

impl FileInfo {
    pub fn new(uri: String) -> Self {
        Self {
            version: None,
            uri,
            valid: true,
            opened: false,
            need_push: false,
            file_info_ast: FileInfoAst {
                text_hash: 0,
                indexed_hash: 0,
                text_document: OnceCell::new(),
                ast: Ast::Pending,
            },
            diagnostics: HashMap::default(),
            noqas_blocs: HashMap::default(),
            noqas_lines: HashMap::default(),
            validated_hash: None,
            diagnostic_filters: Vec::new(),
            diag_test_comments: vec![],
            last_used: Cell::new(0),
            alias_values: RefCell::default(),
        }
    }

    /// Mark this file as just used (LRU order of the AST/text cache).
    pub fn touch(&self) {
        self.last_used.set(FILE_ACCESS_TICK.fetch_add(1, Ordering::Relaxed));
    }

    /// Estimated RAM held by data of this file that can be dropped and rebuilt from disk:
    /// the parsed Python AST and the source text. Opened files are never evictable,
    /// because their content comes from the editor, not from disk.
    fn evictable_bytes(&self) -> usize {
        if self.opened {
            return 0;
        }
        let text_len = self.file_info_ast.text_document.get().map(|td| td.contents().len()).unwrap_or(0);
        match &self.file_info_ast.ast {
            Ast::PythonAst(_) => text_len * (1 + AST_BYTES_PER_SOURCE_BYTE),
            // Data and asset files: their symbols are built, only the text stays around.
            // A Python file without AST: a text reloaded by `text_document` (positions, diagnostics).
            Ast::XmlAst | Ast::CsvAst | Ast::JsAst(_) | Ast::PoAst | Ast::Pending => text_len,
        }
    }

    /// Drop the Python AST and source text (only the text for XML/CSV/JS files). They are
    /// reloaded by [`Self::prepare_ast`] or [`Self::text_document`] when needed. Also what
    /// `file_cache = false` does to a file after its validation.
    /// The hash of the indexed content is kept: an eviction is not a change (see [`Self::update`]).
    pub fn evict_ast(&mut self) {
        let fia = &mut self.file_info_ast;
        if matches!(fia.ast, Ast::PythonAst(_)) {
            fia.ast = Ast::Pending;
            fia.text_hash = 0; // rebuilt with the AST by `prepare_ast`
        }
        // XML/CSV/JS keep their AST and their (still valid) hash: only the text is reloaded,
        // by `text_document`, which does not rebuild anything.
        fia.text_document = OnceCell::new();
    }

    /// A text was just loaded (for a data/asset file, its symbols are built from it).
    fn record_loaded_text(&self) {
        self.touch();
        let len = self.file_info_ast.text_document.get().map(|td| td.contents().len()).unwrap_or(0);
        AST_BYTES_SINCE_SCAN.fetch_add(len, Ordering::Relaxed);
    }

    fn record_loaded_python_ast(&self) {
        self.touch();
        let len = self.file_info_ast.text_document.get().map(|td| td.contents().len()).unwrap_or(0);
        AST_BYTES_SINCE_SCAN.fetch_add(len * (1 + AST_BYTES_PER_SOURCE_BYTE), Ordering::Relaxed);
    }

    /// Replace the text (and drop the text read from disk on demand, if any).
    fn set_text_document(&mut self, text_document: TextDocument) {
        self.file_info_ast.text_document = OnceCell::from(text_document);
    }

    /// The text of the file. An evicted text is reloaded from disk (not for opened or untitled
    /// files, whose text only lives in memory and is never evicted): `None` only if the file
    /// cannot be read.
    pub fn text_document(&self) -> Option<&TextDocument> {
        if let Some(text_document) = self.file_info_ast.text_document.get() {
            return Some(text_document);
        }
        if self.opened || FileMgr::is_untitled(&self.uri) {
            return None;
        }
        let content = crate::utils::read_source(&self.uri).ok()?;
        let text_document = self.file_info_ast.text_document.get_or_init(|| TextDocument::new(content, self.version.unwrap_or(-1)));
        self.record_loaded_text();
        Some(text_document)
    }

    /// The value assigned to the type alias whose name is at `range`: `find` looks it up once for each text, as it
    /// parses the whole file when the AST is evicted.
    pub fn alias_value(&self, range: TextRange, find: impl FnOnce(&Self) -> Option<Expr>) -> Option<Expr> {
        if let Some(value) = self.alias_values.borrow().get(&range) {
            return value.clone();
        }
        let value = find(self);
        self.alias_values.borrow_mut().insert(range, value.clone());
        value
    }

    /// Whether the text is present, after reloading it from disk if it was evicted (see [`Self::text_document`]).
    pub fn ensure_text_document(&self) -> bool {
        self.text_document().is_some()
    }
    pub fn update(session: &mut SessionInfo, key: FileInfoKey, path: &str, content: Option<&[TextDocumentContentChangeEvent]>, version: Option<i32>, is_external: bool, force: bool, is_untitled: bool) -> bool {
        // update the file info with the given information.
        // path: indicates the path of the file
        // content: if content is given, it will be used to update the ast and text_rope, if not, the loading will be from the disk
        // version: if the version is provided, the file_info wil be updated only if the new version is higher.
        // -100 can be given as version number to indicates that the file has not been opened yet, and that we have to load it ourself
        // See https://github.com/Microsoft/language-server-protocol/issues/177
        // Return true if the update has been done and not discarded
        {
            let file = &mut session.file_mgr_mut()[key];
            match version {
                // -100, Set version to -100 later only if no failure occurs
                Some(-100) => if file.opened && !force {
                    // Opened files can only receive version -100 if forced, abort
                    return false;
                },
                // normal version number, we update if higher, and set to opened anyway
                Some(version) => {
                    file.opened = true;
                    if file.version.map(|v| version <= v).unwrap_or(false) && !force {
                        // If the version is not higher, we do not update the file
                        return false;
                    }
                    file.version = Some(version);
                }
                // no version provided, we update only if the file is not opened or on force
                None if file.version.is_some() && !force => return false,
                _ => {},
            }
        }
        // the text of a JS file before this change: where the records of the last text that parsed are moved from
        // (`js_last_good`); an evicted text is not read again
        let previous_js = if path.ends_with(".js") || path.ends_with(".ts") {
            session.file_mgr()[key].file_info_ast.text_document.get().map(|text| text.contents().to_string())
        } else {
            None
        };
        // a change of a file that was not opened (its didOpen could not be read)
        if let Some(content) = content
            && !(content.len() == 1 && content[0].range.is_none())
            && (session.file_mgr()[key].file_info_ast.text_document.get().is_none() || version.is_none()) {
                session.log_message(MessageType::ERROR, format!("Change of the file {path}, which is not open, ignored"));
                return false;
            }
        if let Some(content) = content {
            // If we are in did open, we create a new text_document
            // I.E. we have one content change event with no range
            // See [`Odoo:handle_did_open`]
            let encoding = session.sync_odoo.encoding;
            let file = &mut session.file_mgr_mut()[key];
            if content.len() == 1 && content[0].range.is_none() {
                let text_document = TextDocument::new(content[0].text.clone(), file.version.expect("Expected version on file did Open"));
                file.set_text_document(text_document);
            } else {
                // a change of an opened file, whose text is never evicted
                file.file_info_ast.text_document.get_mut().unwrap().apply_changes(content, version.unwrap(), encoding);
            }
        } else if is_untitled {
            session.log_message(MessageType::ERROR, format!("Attempt to update untitled file {}, without changes", path));
            return false;
        } else {
            // A pre-parser worker thread may have already read (and for Python
            // also parsed) this file ahead of the build. If so, slot the
            // prepared payload straight in — no disk read. See
            // `crate::core::pre_parser`.
            let sanitized_path = Path::new(path).sanitize_cow();
            let preloaded = SyncOdoo::take_preloaded(session, &sanitized_path);
            // The payload is the disk text of a first build: a file that is opened in the editor
            // keeps the editor text, and a file that was indexed before (an evicted AST) goes
            // through the hash comparison below. In both cases the payload is dropped.
            let usable = {
                let file = &session.file_mgr()[key];
                !file.opened && file.file_info_ast.indexed_hash == 0
            };
            if let Some(preloaded) = preloaded.filter(|_| usable) {
                Self::apply_preloaded(session, key, preloaded);
                if version == Some(-100) && !session.file_mgr()[key].opened {
                    session.file_mgr_mut()[key].version = Some(-100);
                }
                return true;
            }
            match crate::utils::read_source(path) {
                Ok(content) => {
                    if version == Some(-100) && !session.file_mgr()[key].opened {
                        session.file_mgr_mut()[key].version = Some(-100);
                    }
                    let file = &mut session.file_mgr_mut()[key];
                    let text_document = TextDocument::new(content, file.version.unwrap_or(-1));
                    file.set_text_document(text_document);
                },
                Err(e) => {
                    session.log_message(MessageType::ERROR, format!("Failed to read file {}, with error {}", path, e));
                    return false;
                },
            };
        }
        let (old_hash, new_hash) = {
            let file = &session.file_mgr()[key];
            let old_hash = file.file_info_ast.indexed_hash;
            let new_hash = hash_text_document(file.file_info_ast.text_document.get().unwrap());
            (old_hash, new_hash)
        };
        if old_hash == new_hash {
            // Same content as indexed (also after an eviction): the AST, if evicted, is rebuilt
            // on demand by `prepare_ast`, and the text loaded here is a candidate for eviction.
            session.file_mgr()[key].record_loaded_text();
            return false;
        }
        session.file_mgr_mut()[key].file_info_ast.text_hash = new_hash;
        session.file_mgr_mut()[key].file_info_ast.indexed_hash = new_hash;
        session.file_mgr_mut()[key].alias_values.get_mut().clear();
        // The reports of an XML file all come from its rebuild (syntax, arch, validation), which replaces
        // each of them: kept until then, they do not vanish and come back on each edit
        if !session.file_mgr()[key].uri.ends_with(".xml") {
            session.file_mgr_mut()[key].clear_diagnostics();
        }
        // those of the text before, see `hold_diagnostics`
        if let Some(kept) = session.file_mgr_mut().awaiting_validation.get_mut(&key) {
            kept.clear();
        }
        Self::_build_ast(session, key, is_external, previous_js);
        true
    }

    /// `previous_js`: the text of a JS file before the change that is built now, if there was one
    pub fn _build_ast(session: &mut SessionInfo, key: FileInfoKey, is_external: bool, previous_js: Option<String>) {
        let ext = Path::new(&session.file_mgr()[key].uri).extension().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase());
        match ext.as_deref() {
            Some("xml") => {
                session.file_mgr_mut()[key].file_info_ast.ast = Ast::XmlAst;
                session.file_mgr()[key].record_loaded_text();
            }
            Some("csv") => {
                session.file_mgr_mut()[key].file_info_ast.ast = Ast::CsvAst;
                session.file_mgr()[key].record_loaded_text();
            }
            Some("po") | Some("pot") => {
                session.file_mgr_mut()[key].file_info_ast.ast = Ast::PoAst;
                session.file_mgr()[key].record_loaded_text();
            }
            Some("js") | Some("ts") => {
                FileInfo::build_js_ast(session, key, is_external, previous_js);
                session.file_mgr()[key].record_loaded_text();
            }
            _ => {
                FileInfo::build_python_ast(session, key, is_external);
            }
        }
    }

    fn build_python_ast(session: &mut SessionInfo, key: FileInfoKey, is_external: bool) {
        let source_type = python_source_type(&session.file_mgr()[key].uri);
        let parsed = {
            let file = &session.file_mgr()[key];
            // the builders run right after the text is set (`update`, `prepare_ast`)
            parse_python(file.file_info_ast.text_document.get().unwrap(), source_type, session.sync_odoo.encoding, session.sync_odoo.test_mode, is_external)
        };
        if !is_external {
            let file = &mut session.file_mgr_mut()[key];
            file.noqas_blocs = parsed.noqas_blocs;
            file.noqas_lines = parsed.noqas_lines;
            // Assign, not extend: the AST can be rebuilt after an eviction.
            file.diag_test_comments = parsed.diag_test_comments;
        }
        let (valid, diagnostics) = Self::syntax_diagnostics(session, &parsed.indexed_module.parsed);
        session.file_mgr_mut()[key].valid = valid;
        session.file_mgr_mut()[key].file_info_ast.ast = Ast::PythonAst(parsed.indexed_module);
        session.file_mgr_mut()[key].replace_diagnostics(DiagnosticSource::PY_SYNTAX, diagnostics);
        session.file_mgr()[key].record_loaded_python_ast();
    }

    /// Build the SYNTAX-step diagnostics (OLS01000) for a parsed Python module.
    /// Returns whether the module is syntactically valid along with the diagnostics.
    fn syntax_diagnostics(session: &SessionInfo, parsed: &Parsed<ModModule>) -> (bool, Vec<Diag>) {
        let mut diagnostics = vec![];
        let mut valid = true;
        for error in parsed.errors().iter() {
            valid = false;
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS01000, &[&error.error.to_string()], error.location));
        }
        (valid, diagnostics)
    }

    /// Slot a [`PreloadedFile`] payload produced by a background [`crate::core::pre_parser`]
    /// worker into this `FileInfo`, instead of reading (and, for Python, parsing)
    /// the file inline. For Python this mirrors the Python branch of
    /// [`Self::_build_ast`] — syntax diagnostics are built here because they
    /// depend on the session's diagnostic config.
    fn apply_preloaded(session: &mut SessionInfo, key: FileInfoKey, preloaded: PreloadedFile) {
        match preloaded {
            PreloadedFile::Python { text_hash, text_document, parsed } => {
                let (valid, diagnostics) = Self::syntax_diagnostics(session, &parsed.indexed_module.parsed);
                {
                    let file = &mut session.file_mgr_mut()[key];
                    file.valid = valid;
                    file.alias_values.get_mut().clear();
                    file.noqas_blocs = parsed.noqas_blocs;
                    file.noqas_lines = parsed.noqas_lines;
                    file.diag_test_comments = parsed.diag_test_comments;
                }
                {
                    let fia = &mut session.file_mgr_mut()[key].file_info_ast;
                    fia.text_hash = text_hash;
                    fia.indexed_hash = text_hash;
                    fia.text_document = OnceCell::from(text_document);
                    fia.ast = Ast::PythonAst(parsed.indexed_module);
                }
                session.file_mgr_mut()[key].replace_diagnostics(DiagnosticSource::PY_SYNTAX, diagnostics);
                session.file_mgr()[key].record_loaded_python_ast();
            }
            PreloadedFile::DataFile { text_hash, text_document, ast } => {
                let fia = &mut session.file_mgr_mut()[key].file_info_ast;
                fia.text_hash = text_hash;
                fia.indexed_hash = text_hash;
                fia.text_document = OnceCell::from(text_document);
                fia.ast = ast;
                session.file_mgr()[key].record_loaded_text();
            }
            PreloadedFile::Js { text_hash, text_document, parsed } => {
                {
                    let fia = &mut session.file_mgr_mut()[key].file_info_ast;
                    fia.text_hash = text_hash;
                    fia.indexed_hash = text_hash;
                    fia.text_document = OnceCell::from(text_document);
                }
                FileInfo::apply_parsed_js(session, key, *parsed, None);
                session.file_mgr()[key].record_loaded_text();
            }
        }
    }

    fn build_js_ast(session: &mut SessionInfo, key: FileInfoKey, _is_external: bool, previous: Option<String>) {
        let parsed = {
            let contents = session.file_mgr()[key].file_info_ast.text_document.get().unwrap().contents();
            parse_js(contents, &session.file_mgr()[key].uri, &session.sync_odoo.js_lint)
        };
        FileInfo::apply_parsed_js(session, key, parsed, previous);
    }

    /// Lint a JS file again (its lint config changed), and publish its diagnostics.
    pub fn relint(session: &mut SessionInfo, key: FileInfoKey) {
        if matches!(session.file_mgr()[key].file_info_ast.ast, Ast::JsAst(_)) && session.file_mgr()[key].text_document().is_some() {
            FileInfo::build_js_ast(session, key, false, None);
            FileInfo::publish_diagnostics(session, key);
        }
    }

    /// Store a [`ParsedJs`] on this `FileInfo` and feed the OWL maps with it. This is
    /// the session-dependent half of a JS build: it runs on the build thread whether
    /// the file was parsed inline ([`Self::build_js_ast`]) or by a pre-parse worker
    /// ([`Self::apply_preloaded`]), so `js_arch_builder::build` keeps seeing files in
    /// build order either way.
    ///
    /// A file that does not parse at all (`parsed.fatal`) keeps the components of the last text that gave a program,
    /// moved to the places they have in the text now (`previous`: the text before this change, if it is known), and its
    /// inline templates; see [`crate::core::js_last_good`].
    fn apply_parsed_js(session: &mut SessionInfo, key: FileInfoKey, parsed: ParsedJs, previous: Option<String>) {
        let uri = session.file_mgr()[key].uri.clone();
        let mut inline_templates = parsed.inline_templates;
        if parsed.fatal {
            let SyncOdoo { file_mgr, component_mgr, js_registry, js_patches, .. } = &mut *session.sync_odoo;
            if let Some(text) = file_mgr[key].file_info_ast.text_document.get() {
                component_mgr.keep_file(&uri, previous.as_deref(), text.contents());
                js_registry.keep_file(&uri, previous.as_deref(), text.contents());
                js_patches.keep_file(&uri, previous.as_deref(), text.contents());
            }
            if let Ast::JsAst(old) = &file_mgr[key].file_info_ast.ast {
                inline_templates = old.inline_templates.clone();
            }
            session.sync_odoo.js_components.index_file(&uri, parsed.components, true);
        } else {
            session.sync_odoo.js_components.index_file(&uri, parsed.components, parsed.interface.syntax_error);
            session.sync_odoo.component_mgr.index_file(&uri, parsed.component_descriptors);
            session.sync_odoo.component_mgr.set_foreign_maps(&uri, parsed.foreign_maps);
            session.sync_odoo.js_registry.index_file(&uri, parsed.registry);
            // a text that has a syntax error keeps the patches of the last good one: the members stay while it is typed
            let text = session.file_mgr()[key].file_info_ast.text_document.get().map(|text| text.contents().to_string());
            if let Some(text) = text {
                // a `patch(` that is still in the text but is no patch now (`Parent.prototyp`) is a text in the making too
                let in_the_making = parsed.interface.syntax_error || (parsed.patches.is_empty() && text.contains("patch("));
                if in_the_making && session.sync_odoo.js_patches.patch_file(&uri).is_some() {
                    session.sync_odoo.js_patches.keep_file(&uri, previous.as_deref(), &text);
                } else {
                    session.sync_odoo.js_patches.index_file(&uri, &text, parsed.patches);
                }
            }
        }
        session.file_mgr_mut()[key].file_info_ast.ast = Ast::JsAst(JsAst {
            js_decls: parsed.decls,
            inline_templates,
            js_imports: parsed.imports,
            js_reexports: parsed.reexports,
            has_exports: parsed.has_exports,
            interface: parsed.interface,
        });
        let to_diag = |diags: Vec<OxcDiagnostic>|
            diags.iter().filter_map(js_utils::oxc_diagnostic_to_diag).collect();
        session.file_mgr_mut()[key].replace_diagnostics(DiagnosticSource::JS_OXC_SYNTAX, to_diag(parsed.syntax_diagnostics));
        session.file_mgr_mut()[key].replace_diagnostics(DiagnosticSource::JS_OXC_LINT, to_diag(parsed.lint_diagnostics));
    }

    pub(crate) fn collect_js_imports(parser_module_record: &oxc::syntax::module_record::ModuleRecord) -> ParsedJsImports {
        let mut imports: Vec<JsImport> = parser_module_record.requested_modules
            .iter()
            .flat_map(|(spec, requests)| requests.iter().map(|request| JsImport {
                specifier: spec.into_string(),
                range: span_to_range(request.span), 
            }))
            .collect();
        // Sort by source order
        imports.sort_by_key(|import| import.range.start());
        let mut reexports: Vec<String> = parser_module_record.indirect_export_entries
            .iter()
            .chain(parser_module_record.star_export_entries.iter())
            .filter_map(|entry| entry.module_request.as_ref())
            .map(|request| request.name.as_str().to_string())
            .collect();
        reexports.sort();
        reexports.dedup();

        // Local class name → how the module exports it. A renamed export
        // (`export { Foo as Bar }`) stays `None` so it falls back to a shim.
        let export_name = |name: &ExportExportName| match name {
            ExportExportName::Name(n) => Some(n.name.as_str().to_string()),
            ExportExportName::Default(_) => Some("default".to_string()),
            ExportExportName::Null => None,
        };
        let mut interface = JsModuleInterface {
            export_names: parser_module_record.local_export_entries.iter()
                .chain(parser_module_record.indirect_export_entries.iter())
                .filter_map(|entry| export_name(&entry.export_name))
                .collect(),
            has_star_export: !parser_module_record.star_export_entries.is_empty(),
            ..Default::default()
        };
        for entry in parser_module_record.import_entries.iter().filter(|entry| !entry.is_type) {
            let (name, span) = match &entry.import_name {
                ImportImportName::Name(n) => (n.name.as_str().to_string(), n.span),
                ImportImportName::Default(span) => ("default".to_string(), *span),
                ImportImportName::NamespaceObject => continue,
            };
            interface.named_imports.push(JsNamedImport { specifier: entry.module_request.name.as_str().to_string(), name, range: span_to_range(span) });
        }
        // `export { a } from "x"`; the re-export of an imported binding has the span of its import
        for entry in parser_module_record.indirect_export_entries.iter().filter(|entry| !entry.is_type) {
            let (Some(request), ExportImportName::Name(n)) = (&entry.module_request, &entry.import_name) else { continue };
            let range = span_to_range(n.span);
            if !interface.named_imports.iter().any(|import| import.range == range) {
                interface.named_imports.push(JsNamedImport { specifier: request.name.as_str().to_string(), name: n.name.as_str().to_string(), range });
            }
        }
        interface.named_imports.sort_by_key(|import| import.range.start());

        let mut exports: HashMap<String, JsExportKind> = HashMap::default();
        for entry in parser_module_record.local_export_entries.iter() {
            let Some(local) = entry.local_name.name() else { continue };
            let kind = match &entry.export_name {
                ExportExportName::Default(_) => JsExportKind::Default,
                ExportExportName::Name(n) if n.name.as_str() == local.as_str() => {
                    JsExportKind::Named
                }
                _ => continue,
            };
            exports.insert(local.as_str().to_string(), kind);
        }

        // Local binding name -> what it points at. `import_name` matches the source,
        // `local_name` is the alias. (`import { cat as tiger } from "specifier"`).
        let mut import_bindings: HashMap<String, ImportSource> = HashMap::default();
        for entry in parser_module_record.import_entries.iter() {
            if entry.is_type {
                continue;
            }
            let kind = match &entry.import_name {
                ImportImportName::Name(n) => JsImportKind::Named(n.name.as_str().to_string()),
                ImportImportName::Default(_) => JsImportKind::Default,
                // not needed for our only use case: resolving an `extends imported_name`
                ImportImportName::NamespaceObject => continue,
            };
            import_bindings.insert(
                entry.local_name.name.as_str().to_string(),
                ImportSource { specifier: entry.module_request.name.as_str().to_string(), kind },
            );
        }

        ParsedJsImports { imports, reexports, exports, import_bindings, interface }
    }

    /* if ast has been set to none to lower memory usage, try to reload it */
    pub fn prepare_ast(session: &mut SessionInfo, key: FileInfoKey) {
        let file = &mut session.file_mgr_mut()[key];
        let Some(text_hash) = file.text_document().map(hash_text_document) else {
            return;
        };
        // The hash of this text, not of the indexed content: if the file changed on disk since, the
        // guards see that the AST no longer matches the symbols, and the next update of the file
        // still sees a change (see `update`).
        file.file_info_ast.text_hash = text_hash;
        let is_external = !session.file_mgr()[key].opened && session.ep_mgr().is_public_only_path(&session.file_mgr()[key].uri);
        FileInfo::_build_ast(session, key, is_external, None);
    }

    /// Scan a parsed module's comment tokens for `noqa` directives and (in test mode)
    /// `# OLS` test-expectation comments.
    fn scan_noqa(
        parsed_module: &Parsed<ModModule>,
        source: &str,
        text_document: &TextDocument,
        encoding: PositionEncoding,
        parse_test_comments: bool,
    ) -> NoqaScan {
        fn add_noqa_bloc(blocs: &mut HashMap<u32, NoqaInfo>, index: u32, noqa: NoqaInfo) {
            if let Some(existing) = blocs.remove(&index) {
                blocs.insert(index, combine_noqa_info(&[existing, noqa]));
            } else {
                blocs.insert(index, noqa);
            }
        }
        let mut blocs: HashMap<u32, NoqaInfo> = HashMap::default();
        let mut lines: HashMap<u32, NoqaInfo> = HashMap::default();
        let mut test_comments: Vec<(u32, Vec<String>)> = Vec::new();
        let mut is_first_expr: bool = true;
        // the directive of a line of its own, for the function or class right below it
        let mut noqa_to_add: Option<NoqaInfo> = None;
        // where that function or class starts: at its first decorator, if any
        let mut definition: Option<u32> = None;
        // the last token that is no comment and no empty line
        let mut previous: Option<TokenKind> = None;
        let mut open_brackets: usize = 0;
        for token in parsed_module.tokens().iter() {
            let kind = token.kind();
            match kind {
                TokenKind::Comment => {
                    let text = &source[token.range()];
                    let line_of = |offset| text_document.index().source_location(offset, text_document.contents(), encoding).line.to_zero_indexed() as u32;
                    let start = token.start().to_usize();
                    let own_line = source[..start].rsplit(['\n', '\r']).next().unwrap_or("").trim().is_empty();
                    if let Some(noqa) = NoqaInfo::of_comment(text) {
                        if !own_line {
                            lines.insert(line_of(token.start()), noqa);
                            continue;
                        }
                        if is_first_expr {
                            add_noqa_bloc(&mut blocs, 0, noqa);
                        } else if open_brackets == 0 {
                            noqa_to_add = Some(noqa);
                        }
                    }
                    if own_line && let Some(noqa) = NoqaInfo::of_file_comment(text) {
                        add_noqa_bloc(&mut blocs, 0, noqa);
                    }
                    if parse_test_comments
                        && (text.starts_with("#OLS") || text.starts_with("# OLS")) {
                            let codes = text.split(",").map(|s| s.trim().trim_start_matches('#').trim().to_string()).collect::<Vec<String>>();
                            test_comments.push((line_of(token.start()), codes));
                        }
                    continue;
                },
                TokenKind::NonLogicalNewline => continue,
                TokenKind::Lpar | TokenKind::Lsqb | TokenKind::Lbrace => open_brackets += 1,
                // it is never inside of brackets: one left open while typing ends here
                TokenKind::Newline => open_brackets = 0,
                TokenKind::Rpar | TokenKind::Rsqb | TokenKind::Rbrace => open_brackets = open_brackets.saturating_sub(1),
                _ => {},
            }
            is_first_expr = false;
            let starts_statement = !matches!(kind, TokenKind::Newline | TokenKind::Indent | TokenKind::Dedent)
                && matches!(previous, None | Some(TokenKind::Newline | TokenKind::Indent | TokenKind::Dedent | TokenKind::Semi));
            if starts_statement {
                if matches!(kind, TokenKind::At | TokenKind::Async | TokenKind::Def | TokenKind::Class) {
                    definition.get_or_insert(token.start().to_u32());
                } else {
                    (definition, noqa_to_add) = (None, None);
                }
            } else if previous == Some(TokenKind::Async) && kind != TokenKind::Def {
                // `async with`, `async for`
                (definition, noqa_to_add) = (None, None);
            }
            if matches!(kind, TokenKind::Def | TokenKind::Class)
                && let Some(start) = definition.take()
                && let Some(noqa) = noqa_to_add.take()
            {
                add_noqa_bloc(&mut blocs, start, noqa);
            }
            previous = Some(kind);
        }
        NoqaScan { blocs, lines, test_comments }
    }

    /// The file was read with a syntax error of XML (it does not parse)
    pub fn has_xml_syntax_error(&self) -> bool {
        self.diagnostics.get(&DiagnosticSource::XML_SYNTAX).is_some_and(|diagnostics| !diagnostics.is_empty())
    }

    pub fn replace_diagnostics(&mut self, step: DiagnosticSource, diagnostics: Vec<Diag>) {
        self.need_push = true;
        self.diagnostics.insert(step, diagnostics);
    }

    pub fn update_validation_diagnostics(&mut self, diagnostics: HashMap<DiagnosticSource, Vec<Diag>>) {
        self.need_push = true;
        for (key, value) in diagnostics {
            self.diagnostics.entry(key).or_default().extend(value);
        }
    }

    pub fn clear_diagnostics(&mut self) {
        self.need_push = true;
        self.diagnostics.clear();
    }

    pub fn update_diagnostic_filters(session: &mut SessionInfo, key: FileInfoKey) {
        let uri = session.file_mgr()[key].uri.clone();
        let filters = session.sync_odoo.config.diagnostic_filters().iter().filter(|filter| {
            match filter.path_type {
                DiagnosticFilterPathType::In => {
                    filter.paths.iter().any(|p| p.matches(&uri))
                }
                DiagnosticFilterPathType::NotIn => {
                    !filter.paths.iter().any(|p| p.matches(&uri))
                }
            }
        }).cloned().collect::<Vec<_>>();
        session.file_mgr_mut()[key].diagnostic_filters = filters;
    }

    fn js_diagnostics(&self) -> Vec<Diag> {
        // If there are syntax diagnostics, we only send the ones from OXC, to be less noisy
        if let Some(syntax_diags) = self.diagnostics.get(&DiagnosticSource::JS_OXC_SYNTAX)
            && !syntax_diags.is_empty()
        {
            return syntax_diags.clone();
        }
        // whether the config of the user turns the strict family on, read when the first one of them comes
        let mut user_strict: Option<bool> = None;
        let mut diagnostics = vec![];
        diagnostics.extend(self.diagnostics.get(&DiagnosticSource::JS_OXC_LINT).cloned().unwrap_or_default());
        diagnostics.extend(self.diagnostics.get(&DiagnosticSource::JS_VALIDATION).cloned().unwrap_or_default());
        // Filter out tsserver diagnostics that are covered by oxc
        for source in [
            DiagnosticSource::JS_TSSERVER_SYNTAX,
            DiagnosticSource::JS_TSSERVER_SEMANTIC,
            DiagnosticSource::JS_TSSERVER_SUGGESTION,
        ] {
            let Some(source_diags) = self.diagnostics.get(&source) else { continue };
            for diagnostic in source_diags {
                if TSSERVER_DIAGS_COVERED_BY_OXC.contains(&diagnostic.code()) { continue }
                if TSSERVER_DIAGS_STRICT_NOISE.contains(&diagnostic.code())
                    && !*user_strict.get_or_insert_with(|| user_sets_strictness(&self.uri))
                {
                    continue;
                }
                diagnostics.push(diagnostic.clone());
            }
        }
        diagnostics
    }

    /// What the client shows for the text before an edit, to move it to the text after it (see [`Self::hold_diagnostics`])
    pub fn diagnostics_before_edit(session: &SessionInfo, key: FileInfoKey) -> DiagnosticsBeforeEdit {
        let file = &session.file_mgr()[key];
        let reports: Vec<Diag> = match session.file_mgr().awaiting_validation.get(&key) {
            Some(kept) => kept.clone(),
            None => file.diagnostics.values().flatten().filter(|d| !d.has_code(DiagnosticCode::OLS01000)).cloned().collect(),
        };
        let syntax_error = !file.syntax_errors().is_empty();
        match file.file_info_ast.text_document.get() {
            Some(text) if !reports.is_empty() => DiagnosticsBeforeEdit { text: text.contents().to_string(), reports, syntax_error },
            _ => DiagnosticsBeforeEdit { syntax_error, ..Default::default() },
        }
    }

    /// A Python file was edited and waits for its validation: nothing is published for it until then (or until
    /// [`Self::release_all_diagnostics`]), so that its reports do not vanish and come back on each edit. Only a syntax
    /// error, or that it is fixed, is published at once, with the reports of the text before that the edit did not touch.
    pub fn hold_diagnostics(session: &mut SessionInfo, key: FileInfoKey, before: DiagnosticsBeforeEdit) {
        let DiagnosticsBeforeEdit { text: previous, reports, syntax_error } = before;
        let kept = match session.file_mgr()[key].file_info_ast.text_document.get() {
            Some(text) if !reports.is_empty() => {
                let edit = TextEdit::between(&previous, text.contents());
                reports.into_iter().filter_map(|report| report.shifted(|range| edit.shift(range))).collect()
            }
            _ => vec![],
        };
        session.file_mgr_mut().awaiting_validation.insert(key, kept);
        if syntax_error || !session.file_mgr()[key].syntax_errors().is_empty() {
            Self::send_diagnostics(session, key);
        }
    }

    /// The file is validated, or will not be: its diagnostics are published as they are now.
    pub fn release_diagnostics(session: &mut SessionInfo, key: FileInfoKey) {
        if session.file_mgr_mut().awaiting_validation.remove(&key).is_some() {
            session.file_mgr_mut()[key].need_push = true;
        }
        Self::publish_diagnostics(session, key);
    }

    /// The reports of `codes` the client shows for the file, where they are in its present text: those of the text before an
    /// edit until the file is validated, and then its own.
    pub fn shown_reports(session: &SessionInfo, key: FileInfoKey, codes: &[DiagnosticCode]) -> Vec<Diag> {
        let file = &session.file_mgr()[key];
        let reports = match session.file_mgr().awaiting_validation.get(&key) {
            Some(kept) => Some(kept),
            // the offsets are those of the text that was validated
            None if file.validated_hash == Some(file.file_info_ast.text_hash) => file.diagnostics.get(&DiagnosticSource::PY_VALIDATION),
            None => None,
        };
        reports.into_iter().flatten().filter(|report| codes.iter().any(|code| report.has_code(*code))).cloned().collect()
    }

    /// Whether a `noqa` silences `code` on the line of `offset`, or on those it goes on with after a backslash or in a
    /// string of several lines, where no comment can stand. `tokens` are those of the text.
    pub fn is_silenced_at(&self, offset: TextSize, code: DiagnosticCode, tokens: &Tokens, encoding: PositionEncoding) -> bool {
        if self.noqas_lines.is_empty() {
            return false;
        }
        let Some(text) = self.text_document() else { return false };
        let first = self.offset_to_position(offset.to_u32(), encoding).line;
        let code = code.to_string();
        let mut end = offset.to_usize();
        for (number, line) in (first..).zip(text.contents()[end..].split_inclusive('\n')) {
            if self.noqas_lines.get(&number).is_some_and(|noqa| noqa.silences(&code)) {
                return true;
            }
            let written = line.trim_end_matches(['\r', '\n']);
            let line_break = TextSize::new((end + written.len()) as u32);
            let next = tokens.partition_point(|token| token.end() <= line_break);
            let in_string = tokens.get(next).is_some_and(|token| token.start() <= line_break
                && matches!(token.kind(), TokenKind::String | TokenKind::FStringMiddle | TokenKind::TStringMiddle));
            if !written.ends_with('\\') && !in_string {
                break;
            }
            end += line.len();
        }
        false
    }

    /// Releases every file that still waits for its validation: a rebuild ended, and nothing would validate them.
    pub fn release_all_diagnostics(session: &mut SessionInfo) {
        let keys: Vec<FileInfoKey> = session.file_mgr().awaiting_validation.keys().copied().collect();
        for key in keys {
            // closed meanwhile, and no file of the workspace: it reports nothing any more
            if !session.file_mgr()[key].opened && !SyncOdoo::is_in_workspace_or_entry(session, &session.file_mgr()[key].uri) {
                session.file_mgr_mut()[key].clear_diagnostics();
            }
            Self::release_diagnostics(session, key);
        }
    }

    fn syntax_errors(&self) -> Vec<Diag> {
        self.diagnostics.get(&DiagnosticSource::PY_SYNTAX).into_iter().flatten().filter(|d| d.has_code(DiagnosticCode::OLS01000)).cloned().collect()
    }

    pub fn publish_diagnostics(session: &mut SessionInfo, key: FileInfoKey) {
        if session.file_mgr().is_awaiting_validation(key) {
            return;
        }
        Self::send_diagnostics(session, key);
    }

    fn send_diagnostics(session: &mut SessionInfo, key: FileInfoKey) {
        if !session.file_mgr()[key].need_push {
            return;
        }
        // pull diagnostics: the client asks for those of the files it has open (see
        // `features::pull_diagnostics`), told to ask again once the rebuild is over
        if session.sync_odoo.pull_diagnostics && session.file_mgr()[key].opened {
            session.file_mgr_mut()[key].need_push = false;
            session.sync_odoo.diagnostics_refresh_pending = true;
            return;
        }
        // Only the files of the workspace, those analyzed as an entry of their own and those the
        // client opened report diagnostics; the others (Odoo, libraries: the JS and XML of their
        // modules are validated too) are only ever cleared.
        let has_diagnostics = !session.file_mgr()[key].diagnostics.values().all(|d| d.is_empty());
        if has_diagnostics && !session.file_mgr()[key].opened && !SyncOdoo::is_in_workspace_or_entry(session, &session.file_mgr()[key].uri) {
            session.file_mgr_mut()[key].need_push = false;
            return;
        }
        let Some((uri, diagnostics, version)) = Self::client_diagnostics(session, key) else { return };
        session.file_mgr_mut()[key].need_push = false;
        // an empty list only clears: nothing to send for a file the client shows nothing for (the
        // thousands of XML, JS and CSV files of Odoo that are validated at load)
        let path = session.file_mgr()[key].uri.clone();
        if !session.file_mgr_mut().set_diagnostics_shown(path, !diagnostics.is_empty()) && diagnostics.is_empty() {
            return;
        }
        session.send_notification(PublishDiagnostics::METHOD, PublishDiagnosticsParams { uri, diagnostics, version });
    }

    /// Pushes the diagnostics of the file again, even if they did not change (a file the client
    /// closed, whose diagnostics it pulled until then).
    pub fn push_diagnostics_again(session: &mut SessionInfo, key: FileInfoKey) {
        session.file_mgr_mut()[key].need_push = true;
        Self::publish_diagnostics(session, key);
    }

    /// The diagnostics of the file as the client gets them (noqa and filters applied), with its
    /// URI and version: `None` if its text cannot be read to place them.
    pub fn lsp_diagnostics(session: &SessionInfo, key: FileInfoKey) -> Option<(Uri, Vec<lsp_types::Diagnostic>, Option<i32>)> {
        Self::place_diagnostics(session, key, None)
    }

    /// Those the client is to show now: [`Self::lsp_diagnostics`], or while the file waits for its validation its syntax
    /// errors and the reports kept from the text before (see [`Self::hold_diagnostics`]).
    pub fn client_diagnostics(session: &SessionInfo, key: FileInfoKey) -> Option<(Uri, Vec<lsp_types::Diagnostic>, Option<i32>)> {
        let held = session.file_mgr().awaiting_validation.get(&key).map(|kept| {
            let mut held = session.file_mgr()[key].syntax_errors();
            held.extend(kept.iter().cloned());
            held
        });
        Self::place_diagnostics(session, key, held)
    }

    /// `held`: these instead of the diagnostics of the file
    fn place_diagnostics(session: &SessionInfo, key: FileInfoKey, held: Option<Vec<Diag>>) -> Option<(Uri, Vec<lsp_types::Diagnostic>, Option<i32>)> {
        // Diagnostics keep offsets; converting them to positions needs the text,
        // which may have been evicted from the AST/text cache.
        let has_diagnostics = !session.file_mgr()[key].diagnostics.values().all(|d| d.is_empty());
        if has_diagnostics && !session.file_mgr()[key].ensure_text_document() {
            return None;
        }
        let file = &session.file_mgr()[key];
        let mut all_diagnostics = Vec::new();
        let mut seen = HashSet::default();
        let is_js = file.file_info_ast.ast.kind() == AstKind::JsAst;
        let diagnostics = if let Some(held) = held {
            held
        } else if is_js {
            Self::js_diagnostics(file)
        } else {
            file.diagnostics.values().flatten().cloned().collect::<Vec<_>>()
        };

        let uri = FileMgr::pathname2uri(&file.uri);
        let text_range_to_lsp_range = |range| file.text_range_to_range(range, session.sync_odoo.encoding);

        'diagnostics: for d in diagnostics {
            //check noqa lines
            let lsp_diag = d.into_lsp(&uri, text_range_to_lsp_range);
            let updated_line = lsp_diag.range.start.line;
            if let Some(noqa_line) = file.noqas_lines.get(&updated_line) {
                let silenced = match &lsp_diag.code {
                    None => *noqa_line != NoqaInfo::None,
                    Some(NumberOrString::Number(n)) => noqa_line.silences(&n.to_string()),
                    Some(NumberOrString::String(code)) => noqa_line.silences(code),
                };
                if silenced {
                    continue;
                }
            }
            for filter in file.diagnostic_filters.iter() {
                if !filter.codes.is_empty() {
                    // we pass the filter if we do not have code, or does it not match the filter
                    let Some(updated_code) = &lsp_diag.code else {
                        continue;
                    };
                    let updated_code = match updated_code {
                        NumberOrString::Number(n) => n.to_string(),
                        NumberOrString::String(s) => s.clone(),
                    };
                    if !filter.codes.iter().any(|re| re.is_match(&updated_code)) {
                        continue;
                    }
                }
                if !filter.types.is_empty() {
                    // we pass the filter if we do not have severity, or does it not match the filter
                    let Some(severity) = &lsp_diag.severity else {
                        continue;
                    };
                    if !filter.types.iter().any(|t| {
                        matches!(
                            (t, severity),
                            (DiagnosticSetting::Error, &DiagnosticSeverity::ERROR)
                                | (DiagnosticSetting::Warning, &DiagnosticSeverity::WARNING)
                                | (DiagnosticSetting::Info, &DiagnosticSeverity::INFORMATION)
                                | (DiagnosticSetting::Hint, &DiagnosticSeverity::HINT)
                        )
                    }) {
                        continue;
                    }
                }
                continue 'diagnostics;
            }
            // the same finding on each value an expression may have (`x = x | y` in a branch)
            let (start, end) = (lsp_diag.range.start, lsp_diag.range.end);
            if seen.insert((start.line, start.character, end.line, end.character, lsp_diag.code.clone().map(|code| format!("{code:?}")), lsp_diag.message.clone())) {
                all_diagnostics.push(lsp_diag);
            }
        }
        Some((uri, all_diagnostics, file.version))
    }

    fn offset_to_position_with_text_document(text_document: &TextDocument, offset: u32, encoding: PositionEncoding) -> Position {
        offset_to_position_with_line_index(text_document.index(), text_document.contents(), offset as usize, encoding)
    }

    fn try_offset_to_position_with_text_document(text_document: &TextDocument, offset: u32, encoding: PositionEncoding) -> Option<Position> {
        let location = text_document.index().source_location(offset.into(), text_document.contents(), encoding);
        let line = u32::try_from(location.line.to_zero_indexed()).ok()?;
        let character = u32::try_from(location.character_offset.to_zero_indexed()).ok()?;
        Some(Position::new(line, character))
    }

    /// The position of `offset`, reloading an evicted text (see [`Self::text_document`]); the start of the
    /// file if it cannot be read.
    pub fn offset_to_position(&self, offset: u32, encoding: PositionEncoding) -> Position {
        let Some(text_document) = self.text_document() else {
            warn!("No text for {}: position of offset {offset} unknown", self.uri);
            return Position::default();
        };
        FileInfo::offset_to_position_with_text_document(text_document, offset, encoding)
    }

    fn try_offset_to_position(&self, offset: u32, encoding: PositionEncoding) -> Option<Position> {
        FileInfo::try_offset_to_position_with_text_document(self.text_document()?, offset, encoding)
    }

    pub fn text_range_to_range(&self, range: TextRange, encoding: PositionEncoding) -> Range {
        Range {
            start: self.offset_to_position(range.start().to_u32(), encoding),
            end: self.offset_to_position(range.end().to_u32(), encoding)
        }
    }

    pub fn try_text_range_to_range(&self, range: TextRange, encoding: PositionEncoding) -> Option<Range> {
        Some(Range {
            start: self.try_offset_to_position(range.start().to_usize() as u32, encoding)?,
            end: self.try_offset_to_position(range.end().to_usize() as u32, encoding)?
        })
    }

    pub fn std_range_to_range(&self, range: &std::ops::Range<usize>, encoding: PositionEncoding) -> Range {
        Range {
            start: self.offset_to_position(range.start as u32, encoding),
            end: self.offset_to_position(range.end as u32, encoding)
        }
    }

    fn position_to_offset_with_text_document(text_document: &TextDocument, line: u32, char: u32, encoding: PositionEncoding) -> usize {
        position_to_offset_with_line_index(text_document.index(), text_document.contents(), line, char, encoding)
    }

    /// The offset of a position, reloading an evicted text (see [`Self::text_document`]); 0 if the file
    /// cannot be read.
    pub fn position_to_offset(&self, line: u32, char: u32, encoding: PositionEncoding) -> usize {
        let Some(text_document) = self.text_document() else {
            warn!("No text for {}: offset of {line}:{char} unknown", self.uri);
            return 0;
        };
        FileInfo::position_to_offset_with_text_document(text_document, line, char, encoding)
    }

    /// Returns the offset of the end of the line preceding the line that `offset` is on
    /// (excluding the newline character), using the document's `LineIndex`.
    pub fn prev_line_end(&self, offset: TextSize) -> Option<TextSize> {
        let td = self.text_document()?;
        let index = td.index();
        let line = index.line_index(offset);
        let prev_line = line.checked_sub(OneIndexed::new(1).unwrap()).unwrap_or(line);
        let contents = td.contents();
        let end = index.line_end(prev_line, contents);
        let line_text = &contents[..end.to_usize()];
        let newline_len = if line_text.ends_with("\r\n") { 2 } else if line_text.ends_with('\n') || line_text.ends_with('\r') { 1 } else { 0 };
        Some(end - TextSize::from(newline_len))
    }
}

new_key_type! {
    pub struct FileInfoKey;
}

#[derive(Debug, Clone)]
pub struct FileMgr {
    files: HashMap<String, FileInfoKey>,
    untitled_files: HashMap<String, FileInfoKey>, // key: untitled URI or unique name
    workspace_folders: HashSet<(String, Uri)>,
    file_arena: SlotMap<FileInfoKey, FileInfo>,
    /// The files the client holds pushed diagnostics for. Kept apart from the `FileInfo`s: those
    /// are dropped and created again (a reset of the server, a file deleted and back).
    shown_diagnostics: HashSet<String>,
    /// The Python files edited and not validated since, with the reports of the text before that still have a place
    /// (see [`FileInfo::hold_diagnostics`]).
    awaiting_validation: HashMap<FileInfoKey, Vec<Diag>>,
    /// Multiplier of `ast_cache_size` used by `enforce_ast_budget`; 1 except during a references request.
    ast_budget_factor: usize,
}

impl Default for FileMgr {
    fn default() -> Self {
        Self::new()
    }
}

impl std::ops::Index<FileInfoKey> for FileMgr {
    type Output = FileInfo;
    fn index(&self, k: FileInfoKey) -> &FileInfo {
        &self.file_arena[k]
    }
}

impl std::ops::IndexMut<FileInfoKey> for FileMgr {
    fn index_mut(&mut self, k: FileInfoKey) -> &mut FileInfo {
        &mut self.file_arena[k]
    }
}

/// Characters percent-encoded within a single path segment (in addition to the C0 controls
/// and DEL already covered by [`CONTROLS`]) when building a `file://` URI from a raw
/// filesystem path in [`FileMgr::try_pathname2uri`].
///
/// These are characters that are valid in filenames but that either:
/// - are disallowed unescaped in an RFC 3986 path segment (`[` `]` `^` `` ` `` `|` `{` `}` `<` `>` `"` ` `),
///   which `lsp_types::Uri` enforces strictly (unlike `url::Url`, which follows the more
///   permissive WHATWG URL Standard and leaves them raw), or
/// - would otherwise be misparsed as URL structure rather than literal path content: an
///   unescaped `?` or `#` starts a query/fragment (silently truncating the path), a lone `%`
///   not followed by two hex digits is an invalid percent-escape, and `\` is treated as a
///   segment separator by `url::Url` even outside of Windows/UNC paths (see the `\`-to-`/`
///   normalization in `try_pathname2uri`, which runs first for the paths where `\` really is
///   a separator).
const PATH_SEGMENT_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ').add(b'"').add(b'#').add(b'%').add(b'<').add(b'>').add(b'?')
    .add(b'[').add(b']').add(b'^').add(b'`').add(b'{').add(b'|').add(b'}').add(b'\\');

impl FileMgr {

    pub fn new() -> Self {
        Self {
            files: HashMap::default(),
            untitled_files: HashMap::default(),
            workspace_folders: HashSet::default(),
            file_arena: SlotMap::with_key(),
            shown_diagnostics: HashSet::default(),
            awaiting_validation: HashMap::default(),
            ast_budget_factor: 1,
        }
    }

    pub fn add_or_get_file_info(&mut self, uri: String, is_untitled: bool) -> FileInfoKey {
        let entry = if is_untitled {
            self.untitled_files.entry(uri.to_string())
        } else {
            self.files.entry(uri.to_string())
        };
        *entry.or_insert_with(|| self.file_arena.insert(FileInfo::new(uri)))
    }

    /// Private to keep deletion safe and localized
    /// Records whether the client now holds pushed diagnostics for the file; returns whether it
    /// did until now.
    pub fn set_diagnostics_shown(&mut self, path: String, shown: bool) -> bool {
        if shown {
            !self.shown_diagnostics.insert(path)
        } else {
            self.shown_diagnostics.remove(&path)
        }
    }

    /// Whether the file was edited and not validated since (see [`FileInfo::hold_diagnostics`])
    pub fn is_awaiting_validation(&self, file_info: FileInfoKey) -> bool {
        self.awaiting_validation.contains_key(&file_info)
    }

    /// [`Self::is_awaiting_validation`] of the file at `path`
    pub fn is_path_awaiting_validation(&self, path: &str) -> bool {
        self.files.get(path).is_some_and(|&file_info| self.is_awaiting_validation(file_info))
    }

    pub fn has_awaiting_validation(&self) -> bool {
        !self.awaiting_validation.is_empty()
    }

    fn drop_file_info(&mut self, file_info: FileInfoKey) {
        self.awaiting_validation.remove(&file_info);
        self.file_arena.remove(file_info);
    }

    fn clear_file_infos(&mut self) {
        self.awaiting_validation.clear();
        self.file_arena.clear();
    }

    pub fn get_file_info(&self, path: &str) -> Option<FileInfoKey> {
        let file_info = if Self::is_untitled(path) {
            self.untitled_files.get(path).cloned()
        } else {
            self.files.get(path).cloned()
        };
        if let Some(file_info) = file_info {
            self.file_arena[file_info].touch();
        }
        file_info
    }

    /// Make sure `file_info` has its AST and text, rebuilding them from disk if they were
    /// evicted from the AST/text cache. Called at the entry of the LSP features.
    pub fn ensure_ast(session: &mut SessionInfo, file_info: FileInfoKey) {
        if !session.file_mgr()[file_info].file_info_ast.ast.is_built() {
            FileInfo::prepare_ast(session, file_info);
        }
        session.file_mgr()[file_info].ensure_text_document();
        session.file_mgr()[file_info].touch();
    }

    /// Budget multiplier while a references request runs (cap 4x `ast_cache_size`).
    pub const REFERENCES_AST_BUDGET_FACTOR: usize = 4;

    /// Set the multiplier of the AST budget; returns the previous one, to be restored by the caller.
    pub fn set_ast_budget_factor(session: &mut SessionInfo, factor: usize) -> usize {
        let factor = factor.max(1);
        let previous = std::mem::replace(&mut session.file_mgr_mut().ast_budget_factor, factor);
        if factor < previous {
            // the next `enforce_ast_budget` must scan against the lowered budget, whatever was loaded since the last scan
            AST_BYTES_SINCE_SCAN.store(usize::MAX / 2, Ordering::Relaxed);
        }
        previous
    }

    /// Keep the estimated RAM of evictable ASTs/texts (files not opened in the editor)
    /// within `ast_cache_size`: drop the least recently used ones down to 3/4 of the
    /// budget. Called between two build items and between two LSP messages, where no
    /// AST is being walked (a walker holding the `Arc` of an AST keeps it alive anyway).
    pub fn enforce_ast_budget(session: &mut SessionInfo) {
        let Some(budget) = session.sync_odoo.config.ast_cache_size_bytes() else { return };
        let budget = budget.saturating_mul(session.file_mgr().ast_budget_factor);
        if AST_BYTES_SINCE_SCAN.load(Ordering::Relaxed) < budget / 4 {
            return;
        }
        AST_BYTES_SINCE_SCAN.store(0, Ordering::Relaxed);
        let file_mgr = session.file_mgr_mut();
        let mut total = 0usize;
        let mut candidates: Vec<(u64, usize, FileInfoKey)> = Vec::new();
        for &key in file_mgr.files.values() {
            let bytes = file_mgr.file_arena[key].evictable_bytes();
            if bytes > 0 {
                total += bytes;
                candidates.push((file_mgr.file_arena[key].last_used.get(), bytes, key));
            }
        }
        if total <= budget {
            return;
        }
        candidates.sort_unstable_by_key(|(last_used, _, _)| *last_used);
        let target = budget / 4 * 3;
        let mut evicted = 0usize;
        for (_, bytes, key) in candidates {
            if total <= target {
                break;
            }
            file_mgr.file_arena[key].evict_ast();
            total -= bytes;
            evicted += 1;
        }
        debug!("AST cache: evicted {} files, ~{} MB kept", evicted, total / (1024 * 1024));
    }

    /// Memory profiling (`OLS_MEMPROF`, see `memprof`): what the file cache holds.
    pub fn memprof_report(&self) -> Vec<String> {
        let (mut n, mut with_text, mut with_ast, mut text_bytes) = (0usize, 0usize, 0usize, 0usize);
        let (mut tokens, mut index_nodes, mut stmts) = (0usize, 0usize, 0usize);
        let mut by_ext: HashMap<String, (usize, usize)> = HashMap::default();
        for (path, &key) in self.files.iter() {
            n += 1;
            let fia = &self.file_arena[key].file_info_ast;
            let ext = Path::new(path).extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
            let entry = by_ext.entry(ext).or_default();
            entry.0 += 1;
            if let Some(td) = fia.text_document.get() {
                with_text += 1;
                text_bytes += td.contents().len();
                entry.1 += td.contents().len();
            }
            if let Ast::PythonAst(indexed_module) = &fia.ast {
                with_ast += 1;
                tokens += indexed_module.parsed.tokens().len();
                index_nodes += indexed_module.index_len();
                stmts += indexed_module.parsed.syntax().body.len();
            }
        }
        let mut lines = vec![format!("files:{n}:with_text={with_text}:with_py_ast={with_ast}:text_bytes={text_bytes}")];
        lines.extend(by_ext.into_iter().map(|(ext, (count, bytes))| format!("files_ext:{ext}:count={count}:text_bytes={bytes}")));
        lines.push(format!("pyast:tokens={tokens}:tok_size={}:index_nodes={index_nodes}:idx_elem={}:top_stmts={stmts}",
            std::mem::size_of::<ruff_python_ast::token::Token>(), std::mem::size_of::<usize>() * 2));
        lines
    }

    /// Memory profiling: drop all the Python ASTs (destructive, at the very end of a run).
    pub fn memprof_drop_python_asts(&mut self) {
        for file in self.file_arena.values_mut() {
            if matches!(file.file_info_ast.ast, Ast::PythonAst(_)) {
                file.file_info_ast.ast = Ast::Pending;
            }
        }
    }

    /// Memory profiling: drop all the texts (destructive, at the very end of a run).
    pub fn memprof_drop_texts(&mut self) {
        for file in self.file_arena.values_mut() {
            file.file_info_ast.text_document = OnceCell::new();
        }
    }

    /// Memory profiling: drop all the file infos (destructive, at the very end of a run).
    pub fn memprof_drop_file_infos(&mut self) {
        self.files.clear();
        self.untitled_files.clear();
        self.clear_file_infos();
    }

    /// Whether the file at `path` is open in the editor (without touching it, see [`Self::get_file_info`])
    pub fn is_opened(&self, path: &str) -> bool {
        let files = if Self::is_untitled(path) { &self.untitled_files } else { &self.files };
        files.get(path).is_some_and(|&key| self.file_arena[key].opened)
    }

    pub fn iter_file_keys(&self) -> impl Iterator<Item = &FileInfoKey> {
        self.files.values()
    }

    pub fn contains_path(&self, path: &str) -> bool {
        if Self::is_untitled(path) {
            self.untitled_files.contains_key(path)
        } else {
            self.files.contains_key(path)
        }
    }

    pub fn text_range_to_range(session: &mut SessionInfo, path: &str, range: TextRange) -> Range {
        let file = if Self::is_untitled(path) {
            session.file_mgr().untitled_files.get(path)
        } else {
            session.file_mgr().files.get(path)
        };
        if let Some(&file) = file {
            // only the text is needed: an evicted Python AST is not rebuilt for this
            return session.file_mgr()[file].text_range_to_range(range, session.sync_odoo.encoding);
        }
        // For untitled, never try to read from disk
        if Self::is_untitled(path) {
            session.log_message(MessageType::ERROR, format!("Untitled file {} not found in memory", path));
            return Range::default();
        }
        //file not in cache, let's load text_document on the fly
        match crate::utils::read_source(path) {
            Ok(content) => {
                let text_document = TextDocument::new(content, -1);
                return Range {
                    start: FileInfo::offset_to_position_with_text_document(&text_document, range.start().into(), session.sync_odoo.encoding),
                    end: FileInfo::offset_to_position_with_text_document(&text_document, range.end().into(), session.sync_odoo.encoding)
                };
            },
            Err(_) => session.log_message(MessageType::ERROR, format!("Failed to read file {}", path))
        };
        Range::default()
    }


    pub fn std_range_to_range(session: &mut SessionInfo, path: &str, range: &std::ops::Range<usize>) -> Range {
        let file = if Self::is_untitled(path) {
            session.file_mgr().untitled_files.get(path)
        } else {
            session.file_mgr().files.get(path)
        };
        if let Some(&file) = file {
            // only the text is needed: an evicted Python AST is not rebuilt for this
            return session.file_mgr()[file].std_range_to_range(range, session.sync_odoo.encoding);
        }
        // For untitled, never try to read from disk
        if Self::is_untitled(path) {
            session.log_message(MessageType::ERROR, format!("Untitled file {} not found in memory", path));
            return Range::default();
        }
        //file not in cache, let's load text_document on the fly
        match crate::utils::read_source(path) {
            Ok(content) => {
                let text_document = TextDocument::new(content, -1);
                return Range {
                    start: FileInfo::offset_to_position_with_text_document(&text_document, range.start as u32, session.sync_odoo.encoding),
                    end: FileInfo::offset_to_position_with_text_document(&text_document, range.end as u32, session.sync_odoo.encoding)
                };
            },
            Err(_) => session.log_message(MessageType::ERROR, format!("Failed to read file {}", path))
        };
        Range::default()
    }

    /// Returns true if the path/uri is an untitled (in-memory) file.
    /// by convention, untitled files start with "untitled:".
    pub fn is_untitled(path: &str) -> bool {
        path.starts_with("untitled:")
    }

    pub fn update_file_info(session: &mut SessionInfo, uri: &str, content: Option<&[TextDocumentContentChangeEvent]>, version: Option<i32>, force: bool) -> (bool, FileInfoKey) {
        let is_untitled = Self::is_untitled(uri);
        let is_new = if is_untitled { !session.file_mgr().untitled_files.contains_key(uri) } else { !session.file_mgr().files.contains_key(uri) };
        let file_key = session.file_mgr_mut().add_or_get_file_info(uri.to_string(), is_untitled);
        if is_new {
            FileInfo::update_diagnostic_filters(session, file_key);
        }
        //Do not modify the file if a version is not given but the file is opened
        let mut updated: bool = false;
        if (version.is_some() && version.unwrap() != -100) || !session.file_mgr()[file_key].opened || force {
            // a file on its own becomes an entry once the editor has opened it: after this
            let is_from_editor = content.is_some();
            let is_external = !is_from_editor && session.ep_mgr().is_public_only_path(uri);
            updated = FileInfo::update(session, file_key, uri, content, version, is_external, force, is_untitled);
        }
        (updated, file_key)
    }

    /// Get the cached file info for `symbol`, recreating it from disk if it was
    /// evicted from the cache. The `bool` is false if that recreate attempt
    /// failed to load real content (e.g. the file doesn't exist) - the
    /// returned `FileInfo` is still a valid, usable (if empty) entry either
    /// way. Callers that require actual content should check the flag and
    /// treat a failure as invalid/pending; callers that can tolerate an
    /// absent file (e.g. arch building a module that has no `__init__.py`)
    /// can ignore it.
    pub fn get_or_recreate_file_info(session: &mut SessionInfo, symbol: SourceFileKey) -> (FileInfoKey, bool) {
        let path = session.sync_odoo.symbol_table.file_path(symbol).to_string();
        let maybe_file_info = session.file_mgr().get_file_info(&path);
        match maybe_file_info {
            Some(file_info_key) => (file_info_key, true),
            None => {
                let (loaded, file_info_key) = Self::update_file_info(session, &path, None, Some(-100), true);
                if !loaded {
                    warn!("File info not found for {} at path {}", session.sync_odoo.symbol_table.name(symbol), path);
                }
                (file_info_key, loaded)
            }
        }
    }

    pub fn update_all_file_diagnostic_filters(session: &mut SessionInfo) {
        let file_keys = session.file_mgr().files.values().copied().collect::<Vec<_>>();
        for key in file_keys {
            FileInfo::update_diagnostic_filters(session, key);
        }
    }

    /// Deletes all files that match the given URI or are in its subdirectories.
    /// Note: FileInfoKeys will become invalid after deletion.
    pub fn delete_path_recursive(session: &mut SessionInfo, uri: &str) {
        //delete all files that are the uri or in subdirectory
        let matching_keys: Vec<String> = session.file_mgr_mut().files.keys().filter(|&k| Path::new(k).starts_with(uri)).cloned().collect();
        let publish_diagnostics = SyncOdoo::is_in_workspace_or_entry(session, uri);
        for key in matching_keys {
            Self::delete_entry_by_path(session, &key, publish_diagnostics);
        }
    }

    /// Deletes only the file with the exact URI, not files in subdirectories.
    /// Note: FileInfoKeys will become invalid after deletion.
    pub fn delete_file_path(session: &mut SessionInfo, uri: &str) -> bool{
        Self::delete_entry_by_path(session, uri, SyncOdoo::is_in_workspace_or_entry(session, uri))
    }

    fn delete_entry_by_path(session: &mut SessionInfo, file_path: &str, publish_diagnostics: bool) -> bool{
        let file_mgr = session.file_mgr();
        let Some(file_info) = file_mgr.get_file_info(file_path) else {
            return false;
        };
        if file_mgr[file_info].opened {
            // Do not delete an opened file's cache; handle_did_close decides whether to clear it on close.
            return false;
        }
        Self::delete_entry(session, file_path, file_info, publish_diagnostics)
    }

    pub fn delete_entry_by_key(session: &mut SessionInfo, file_info: FileInfoKey, publish_diagnostics: bool) -> bool{
        let file_mgr = session.file_mgr();
        if file_mgr[file_info].opened {
            return false;
        }
        let file_path = &file_mgr[file_info].uri.clone();
        Self::delete_entry(session, file_path, file_info, publish_diagnostics)
    }

    /// Helper for delete_path and delete_file_path
    ///
    /// Keyed by file_path, and deletes the corresponding FileInfo and clears diagnostics if necessary.
    fn delete_entry(session: &mut SessionInfo, file_path: &str, file_info: FileInfoKey, publish_diagnostics: bool) -> bool{
        let is_untitled = Self::is_untitled(file_path);
        if is_untitled {
            session.file_mgr_mut().untitled_files.remove(file_path);
        } else {
            session.file_mgr_mut().files.remove(file_path);
        }
        if publish_diagnostics || is_untitled || session.file_mgr().is_awaiting_validation(file_info) {
            session.file_mgr_mut()[file_info].clear_diagnostics();
            FileInfo::release_diagnostics(session, file_info);
        }
        session.file_mgr_mut().drop_file_info(file_info);
        session.sync_odoo.component_mgr.forget_file(file_path);
        session.sync_odoo.js_registry.forget_file(file_path);
        session.sync_odoo.js_patches.forget_file(file_path);
        session.sync_odoo.js_components.forget_file(file_path);
        true
    }

    pub fn clear(session: &mut SessionInfo) {
        let files = session.file_mgr().files.values().copied().collect::<Vec<_>>();
        for file in files {
            if session.file_mgr().is_awaiting_validation(file) {
                session.file_mgr_mut()[file].clear_diagnostics();
                FileInfo::release_diagnostics(session, file);
            }
            let file_mgr = session.file_mgr();
            if !file_mgr.is_in_workspace(&file_mgr[file].uri) {
                continue;
            }
            let mut found = false;
            for &entry in session.sync_odoo.entry_point_mgr.custom_entry_points().iter() {
                if file_mgr[file].uri == session.sync_odoo.entry_point_mgr[entry].path() {
                    found = true;
                    break;
                }
            }
            if !found {
                continue;
            }
            session.file_mgr_mut()[file].clear_diagnostics();
            FileInfo::publish_diagnostics(session, file);
        }
        session.file_mgr_mut().clear_file_infos();
        session.file_mgr_mut().files.clear();
        session.file_mgr_mut().untitled_files.clear();
    }

    /// Add workspace folder by name and uri
    /// Same format as received from the client
    pub fn add_workspace_folder(&mut self, name: String, uri: Uri) {
        self.workspace_folders.insert((name, uri));
    }

    /// Remove workspace folder by name and uri
    /// Same format as received from the client
    pub fn remove_workspace_folder(&mut self, name: String, uri: Uri) {
        self.workspace_folders.remove(&(name, uri));
    }

    /// The workspace folders of `other` instead of its own
    pub fn take_workspace_folders(&mut self, other: FileMgr) {
        self.workspace_folders = other.workspace_folders;
    }

    pub fn get_workspace_folders(&self) -> &HashSet<(String, Uri)> {
        &self.workspace_folders
    }

    /// Get workspace folders with sanitized path strings instead of URIs
    pub fn get_processed_workspace_folders(&self) -> HashSet<(String, String)> {
        self.workspace_folders.iter().map(|(name, uri)| {
            (name.clone(), FileMgr::uri2pathname(uri.as_str()))
        }).collect()
    }

    /// Get a map of workspace folder name to sanitized path string
    /// of only unique workspace names, repeated names are skipped
    pub fn get_unique_workspace_folders(&self) -> HashMap<String, String> {
        let mut visited_names= HashSet::default();
        let mut unique_folders = HashMap::default();
        for (name, uri) in self.workspace_folders.iter() {
            if visited_names.insert(name.clone()) {
                unique_folders.insert(name.clone(), FileMgr::uri2pathname(uri.as_str()));
            } else {
                unique_folders.remove(name);
                warn!("Workspace folder name '{}' is not unique, skipping it for unique workspace folder retrieval", name);
            }
        }
        unique_folders
    }

    pub fn is_in_workspace(&self, path: &str) -> bool {
        // by components: `/a/b` does not contain `/a/bc`
        self.workspace_folders.iter().any(|(_, uri)| Path::new(path).starts_with(FileMgr::uri2pathname(uri.as_str())))
    }

    pub fn pathname2uri(s: &str) -> lsp_types::Uri {
        Self::try_pathname2uri(s).unwrap_or_else(|err| panic!("unable to transform pathname to uri: {s}, {}", err))
    }

    pub fn try_pathname2uri(s: &str) -> Result<lsp_types::Uri, String> {
        let pre_uri = if s.starts_with("untitled:"){
            s.to_string()
        } else {
            let mut slash = "";
            if cfg!(windows) {
                slash = "/";
            }
            // If the path starts with \\\\, we want to remove it and also set slash to empty string
            // Such that we have file://wsl.localhost/<path> for example
            // For normal paths we do want file:///C:/...
            // For some editors like PyCharm they use the legacy windows UNC urls so we have file:////wsl.localhost/<path>
            let (replaced, unc) = if s.starts_with("\\\\") {
                slash = "";
                (s.replacen("\\\\", "", 1), true)
            } else {
                (s.to_string(), false)
            };
            // '\' is the path separator for Windows drive paths and for the remainder of a
            // UNC path (e.g. "wsl.localhost\Ubuntu\home\..."); normalize it to '/' before
            // percent-encoding so it's treated as a segment separator rather than literal
            // content to escape.
            let replaced = if cfg!(windows) || unc {
                replaced.replace('\\', "/")
            } else {
                replaced
            };
            // Percent-encode each path segment ourselves instead of relying on url::Url's own
            // encoding: see PATH_SEGMENT_ENCODE_SET for why that isn't sufficient on its own.
            let encoded = replaced.split('/')
                .map(|segment| percent_encoding::utf8_percent_encode(segment, PATH_SEGMENT_ENCODE_SET).to_string())
                .collect::<Vec<_>>()
                .join("/");
            // Use legacy UNC flag to determine if we need four slashes
            match url::Url::parse(&format!("file://{}{}", slash, encoded)) {
                Ok(pre_uri) => {
                    let pre_uri = pre_uri.to_string();
                    if unc && legacy_unc_paths().load(Ordering::Relaxed){
                        pre_uri.replace("file://", "file:////")
                    } else {
                        pre_uri
                    }
                },
                Err(err) => return Err(err.to_string())
            }
        };
        lsp_types::Uri::from_str(&pre_uri).map_err(|err| err.to_string())
    }

    pub fn uri2pathname(s: &str) -> String {
        // Detect legacy UNC path (file:////)
        if s.starts_with("file:////") {
            legacy_unc_paths().store(true, Ordering::Relaxed);
        }
        let str_repr = s.replace("file:////", "file://");
        match url::Url::parse(&str_repr) {
            Ok(url) => {
                match url.to_file_path() {
                    Ok(path) => path.sanitize(),
                    Err(_) => {
                        error!("Unable to convert url to file path: {s}");
                        S!(s)
                    }
                }
            },
            Err(err) => {
                error!("Unable to parse uri: {s}, {}", err);
                S!(s)
            }
        }
    }
}

/// A file pre-loaded by a background [`crate::core::pre_parser`] worker thread,
/// ready to be slotted into a [`FileInfo`] by the build thread without re-reading
/// or re-parsing it from disk. See [`FileInfo::apply_preloaded`].
#[derive(Debug)]
pub enum PreloadedFile {
    /// A fully-parsed Python source: the worker ran read + ruff parse + noqa scan
    /// off the build thread.
    /// The build only rebuilds syntax diagnostics (they depend on session config).
    Python {
        text_hash: u64,
        text_document: TextDocument,
        parsed: ParsedPython,
    },
    /// A pre-read XML/CSV data file (one of the paths listed in the manifest
    /// `data` list). Workers only run [`fs::read_to_string`] — no parsing; the
    /// build thread slots the contents straight in without touching the disk.
    DataFile {
        text_hash: u64,
        text_document: TextDocument,
        ast: Ast,
    },
    /// A fully-parsed JS asset: the worker ran read + OXC parse + semantic + lint off
    /// the build thread. The build thread only feeds the OWL maps with the result,
    /// which it must do in build order.
    Js {
        text_hash: u64,
        text_document: TextDocument,
        parsed: Box<ParsedJs>,
    },
}

impl PreloadedFile {
    /// Estimated RAM held by this payload, to bound the pre-parse cache.
    pub fn estimated_bytes(&self) -> usize {
        match self {
            PreloadedFile::Python { text_document, .. } => text_document.contents().len() * (1 + AST_BYTES_PER_SOURCE_BYTE),
            PreloadedFile::DataFile { text_document, .. } | PreloadedFile::Js { text_document, .. } => text_document.contents().len(),
        }
    }
}

pub fn hash_text_document(text: &TextDocument) -> u64 {
    let mut hasher = FxHasher::default();
    text.hash(&mut hasher);
    hasher.finish()
}

pub fn offset_to_position_with_line_index(
    index: &LineIndex,
    text: &str,
    offset: usize,
    encoding: PositionEncoding
) -> Position {
    // clamp offset to text length
    let mut offset = offset.min(text.len());
    // an offset inside a character (a range of a repaired tree) must not stop the server
    if !text.is_char_boundary(offset) {
        tracing::error!("offset {offset} is inside a character of the text: rounded down (a range of a repaired tree?)");
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
    }
    let offset = u32::try_from(offset).expect("offset fits in u32");
    let location = index.source_location(offset.into(), text, encoding);
    let line = u32::try_from(location.line.to_zero_indexed()).expect("row usize fits in u32");
    let character = u32::try_from(location.character_offset.to_zero_indexed())
        .expect("character usize fits in u32");
    Position::new(line, character)
}

pub fn position_to_offset_with_line_index(
    index: &LineIndex,
    text: &str,
    line: u32,
    character: u32,
    encoding: PositionEncoding,
) -> usize {
    let position = SourceLocation {
        line: OneIndexed::from_zero_indexed(line as usize),
        character_offset: OneIndexed::from_zero_indexed(character as usize),
    };
    index.offset(position, text, encoding).into()
}


#[cfg(test)]
mod uri_path_tests {
    use super::*;

    fn assert_roundtrips(folder_name: &str) {
        let path = if cfg!(windows) {
            format!("C:\\Users\\test\\{}\\file.py", folder_name)
        } else {
            format!("/home/test/{}/file.py", folder_name)
        };
        let uri = FileMgr::try_pathname2uri(&path)
            .unwrap_or_else(|err| panic!("should convert path {:?} to a uri: {}", path, err));

        let roundtrip = FileMgr::uri2pathname(uri.as_str());
        let expected = if cfg!(windows) {
            path.replace("C:", "c:").replace('\\', "/")
        } else {
            path
        };
        assert_eq!(roundtrip, expected, "roundtrip mismatch for uri {}", uri.as_str());
    }

    #[test]
    fn test_pathname2uri_handles_special_characters_in_path() {
        // Characters that are valid in filenames on Linux/Windows but that either aren't
        // allowed raw in an RFC 3986 path segment (brackets, pipe, caret, braces, angle
        // brackets, quote) or would otherwise be misparsed as URL structure by url::Url
        // (query/fragment delimiters, a lone percent sign, a literal backslash).
        for folder_name in [
            "[a_folder]",
            "a folder",
            "a?query",
            "a#frag",
            "a%percent",
            "pipe|char",
            "caret^char",
            "curly{brace}",
            "backtick`char",
            "quote\"char",
            "lt<gt>char",
            "café_émoji_😊",
        ] {
            assert_roundtrips(folder_name);
        }
    }

    #[test]
    #[cfg(not(windows))]
    fn test_pathname2uri_handles_literal_backslash_in_path() {
        // On Linux/macOS, unlike Windows, '\' is a valid filename character rather than a
        // path separator, so it must be percent-encoded rather than treated as a segment
        // boundary (url::Url on its own treats '\' as a separator even for non-Windows paths).
        assert_roundtrips("back\\slash");
    }
}

#[cfg(test)]
mod js_parse_tests {
    use super::*;
    /// Everything a JS parse can yield: an import, a component class, a template reference.
    const COMPONENT: &str = r#"import { useState } from "./state";
export class Counter extends Component {
    static template = "mod.Counter";
}
"#;

    fn assert_extracted(parsed: &ParsedJs, source: &str) {
        assert_eq!(parsed.imports.len(), 1);
        assert_eq!(parsed.imports[0].specifier, "./state");
        // The range is the specifier's literal, quotes included, wherever the header pushed it.
        let range = parsed.imports[0].range;
        assert_eq!(&source[usize::from(range.start())..usize::from(range.end())], "\"./state\"");
        assert_eq!(parsed.component_descriptors.len(), 1);
        assert_eq!(parsed.component_descriptors[0].class_name, "Counter");
        assert!(parsed.component_descriptors[0].template.is_some());
        assert_eq!(parsed.component_descriptors[0].template.as_ref().unwrap().t_name, "mod.Counter");
    }

    /// Under `static/lib` the `@odoo-module` header is what makes a file a module, so a file
    /// without one is not parsed at all
    #[test]
    fn only_static_lib_needs_a_header_to_be_parsed() {
        let headered = format!("/** @odoo-module */\n{COMPONENT}");

        let skipped = parse_js_inner(COMPONENT, "/mod/static/lib/x.js", &JsLint::default());
        assert!(skipped.imports.is_empty());
        assert!(skipped.component_descriptors.is_empty());

        assert_extracted(&parse_js_inner(&headered, "/mod/static/lib/x.js", &JsLint::default()), &headered);
        // `static/src` and `static/tests` are modules unconditionally.
        assert_extracted(&parse_js_inner(COMPONENT, "/mod/static/src/x.js", &JsLint::default()), COMPONENT);
        assert_extracted(&parse_js_inner(COMPONENT, "/mod/static/tests/x.js", &JsLint::default()), COMPONENT);
    }

    #[track_caller]
    fn assert_skipped(parsed: &ParsedJs) {
        assert!(parsed.imports.is_empty());
        assert!(parsed.component_descriptors.is_empty());
    }

    /// Mirrors `is_odoo_module` (`odoo/tools/js_transpiler.py`): `@odoo-module ignore` skips a file
    /// in any folder, and the skipped file still tells that it is ignored.
    #[test]
    fn only_odoo_modules_are_parsed() {
        let headered = format!("/** @odoo-module */\n{COMPONENT}");
        let ignored = format!("// @odoo-module ignore\n{COMPONENT}");
        let (src, tests, lib) = ("/mod/static/src/x.js", "/mod/static/tests/x.js", "/mod/static/lib/x.js");
        let lint = JsLint::default();

        assert_extracted(&parse_js_inner(COMPONENT, src, &lint), COMPONENT);
        assert_extracted(&parse_js_inner(COMPONENT, tests, &lint), COMPONENT);
        assert_skipped(&parse_js_inner(COMPONENT, lib, &lint));

        assert_extracted(&parse_js_inner(&headered, lib, &lint), &headered);

        for path in [src, tests, lib] {
            let parsed = parse_js_inner(&ignored, path, &lint);
            assert_skipped(&parsed);
            assert!(parsed.decls.is_empty(), "{path}");
            assert!(!parsed.has_exports, "{path}");
            assert!(parsed.interface.ignored, "{path}");
        }
    }

    #[test]
    fn an_ignored_file_is_not_linted() {
        let lint = JsLint::default();
        let linted = |source: &str| parse_js_inner(source, "/mod/static/src/x.js", &lint).lint_diagnostics;
        assert!(!linted("a && b;\n").is_empty());
        assert!(linted("// @odoo-module ignore\na && b;\n").is_empty());
    }

    /// A lib file that *is* a module is still not the user's code, so it stays
    /// out of workspace symbols and out of the OXC diagnostics.
    #[test]
    fn a_lib_module_yields_no_decls_or_diagnostics() {
        let parsed = parse_js_inner(&format!("/** @odoo-module */\n{COMPONENT}"), "/mod/static/lib/x.js", &JsLint::default());
        assert!(parsed.decls.is_empty());
        assert!(parsed.syntax_diagnostics.is_empty());
        assert!(parsed.lint_diagnostics.is_empty());
        assert!(!parse_js_inner(COMPONENT, "/mod/static/src/x.js", &JsLint::default()).decls.is_empty());
    }

    /// A `lib/` directory under `static/src` is vendored code as well: still a module (Odoo
    /// transpiles every file of `static/src`), but out of workspace symbols and diagnostics.
    #[test]
    fn a_nested_lib_file_is_a_module_without_decls_or_diagnostics() {
        let unused = format!("{COMPONENT}\nfunction unused() {{ debugger; }}\n");
        for path in ["/mod/static/src/lib/x.js", "/mod/static/src/js/editor/test/lib/x.js"] {
            let parsed = parse_js_inner(&unused, path, &JsLint::default());
            assert_extracted(&parsed, &unused);
            assert!(parsed.decls.is_empty(), "{path}");
            assert!(parsed.lint_diagnostics.is_empty(), "{path}");
        }
        // what stops the module from loading is reported, the lint is not
        let redeclared = format!("{COMPONENT}\nlet twice = 1;\nlet twice = 2;\ndebugger;\n");
        let parsed = parse_js_inner(&redeclared, "/mod/static/src/lib/x.js", &JsLint::default());
        assert_eq!((parsed.syntax_diagnostics.len(), parsed.lint_diagnostics.len()), (1, 0));
        assert!(!parse_js_inner(&unused, "/mod/static/src/library/x.js", &JsLint::default()).lint_diagnostics.is_empty());
    }
}

#[cfg(test)]
mod noqa_tests {
    use super::*;

    fn parsed(text: &str) -> ParsedPython {
        parse_python(&TextDocument::new(text.to_string(), 0), PySourceType::Python, PositionEncoding::Utf16, false, false)
    }

    fn codes(codes: &[&str]) -> Option<NoqaInfo> {
        Some(NoqaInfo::Codes(codes.iter().map(|code| code.to_string()).collect()))
    }

    #[test]
    fn test_noqa_comments() {
        for (comment, expected) in [
            ("# noqa", Some(NoqaInfo::All)),
            ("#noqa", Some(NoqaInfo::All)),
            ("# NOQA", Some(NoqaInfo::All)),
            ("# odools: noqa", Some(NoqaInfo::All)),
            ("# noqa - why it is so", Some(NoqaInfo::All)),
            ("# noqa: F401", codes(&["F401"])),
            ("# noqa:OLS02001", codes(&["OLS02001"])),
            ("# type: ignore # NOQA:F401", codes(&["F401"])),
            ("# pylint: disable=x # noqa", Some(NoqaInfo::All)),
            ("# see noqa", None),
            ("# noqaish", None),
            ("# ruff: noqa", None),
            ("# type: ignore", None),
        ] {
            assert_eq!(NoqaInfo::of_comment(comment), expected, "{comment}");
        }
        let Some(NoqaInfo::Codes(mut several)) = NoqaInfo::of_comment("# noqa: E501, OLS02001 F401 - reason") else { panic!() };
        several.sort();
        assert_eq!(several, ["E501", "F401", "OLS02001"]);
        for (comment, expected) in [
            ("# ruff: noqa", codes(&["F401", "F841"])),
            ("# flake8: noqa", codes(&["F401", "F841"])),
            ("# ruff: noqa: E402, F401", codes(&["F401"])),
            ("# ruff: noqa: F841", codes(&["F841"])),
            ("# ruff: noqa: E402", None),
            ("# noqa", None),
        ] {
            assert_eq!(NoqaInfo::of_file_comment(comment), expected, "{comment}");
        }
        let [f401, f841] = ["F401", "F841"].map(|code| NoqaInfo::Codes(vec![code.to_string()]));
        assert!(f401.silences("OLS02003") && !f401.silences("OLS02001") && !f401.silences("OLS02004"));
        assert!(f841.silences("OLS02004") && !f841.silences("OLS02003"));
    }

    #[test]
    fn test_noqa_places() {
        // (text, the offsets of the blocks it silences as the text that follows them, its lines)
        for (text, blocs, lines) in [
            ("import a  # noqa\n", &[][..], &[0][..]),
            ("# noqa\nimport a\n", &["# noqa"], &[]),
            ("x = 1\n# noqa\ndef f(): ...\n", &["def f"], &[]),
            ("x = 1\n# noqa\n@a\n@b(1)\ndef f(): ...\n", &["@a"], &[]),
            ("x = 1\n@a\n# noqa\nclass C: ...\n", &["@a"], &[]),
            ("x = 1\n# noqa\nasync def f(): ...\n", &["async def"], &[]),
            ("class C:\n    # noqa\n    def f(self): ...\n", &["def f"], &[]),
            // only what is right below it
            ("x = 1\n# noqa\ny = 2\ndef f(): ...\n", &[], &[]),
            ("x = 1\nf(\n    # noqa\n    1)\ndef f(): ...\n", &[], &[]),
            ("x = 1\n# noqa\nasync with a: ...\ndef f(): ...\n", &[], &[]),
            ("import a\n# flake8: noqa\n", &["import a"], &[]),
            // a bracket left open while typing
            ("x = foo(\n# noqa\ndef f(): ...\n# noqa\ndef g(): ...\n", &["def f", "def g"], &[]),
        ] {
            let parsed = parsed(text);
            let mut found: Vec<u32> = parsed.noqas_blocs.keys().copied().collect();
            found.sort();
            let expected: Vec<u32> = blocs.iter().map(|start| text.find(start).unwrap() as u32).collect();
            assert_eq!(found, expected, "{text}");
            let mut found: Vec<u32> = parsed.noqas_lines.keys().copied().collect();
            found.sort();
            assert_eq!(found, lines, "{text}");
        }
    }
}
