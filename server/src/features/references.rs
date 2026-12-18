use crate::constants::{BuildSteps, OYarn, PackageType};
use crate::core::build_scheduler::BuildScheduler;
use crate::core::odoo::{RequestYield, SyncOdoo, Yield};
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr, ExprOrIdent};
use crate::core::file_mgr::{Ast, AstKind, FileInfo, FileInfoKey};
use crate::core::symbols::symbol_table_impl::MemberCache;
use crate::core::symbols::Dependencies;
use crate::core::symbols::ModuleSymbol;
use crate::core::symbols::storage::XmlDataParent;
use crate::core::symbols::symbol_keys::{CsvFileKey, ModuleKey, SourceFileKey, SymbolKey, VariableKey, XmlFileKey};
use crate::core::symbols::storage::SymbolTable;
use crate::features::csv_ast_utils::CsvAstUtils;
use crate::features::ast_utils::AstUtils;
use crate::features::definition::DefinitionFeature;
use crate::features::hierarchy::HierarchyFeature;
use crate::features::goto_utils::{GotoRequest, GotoSource, GotoSourceType, GotoUtils};
use crate::features::js_references;
use crate::features::registry_keys;
use crate::features::node_index_ast::IndexedModule;
use crate::features::python_scopes::{NameKind, PythonScopes};
use crate::features::references_csv::CsvAstReferenceVisitor;
use crate::features::references_xml::XmlAstReferenceVisitor;
use crate::{
    constants::SymType,
    core::file_mgr::FileMgr,
    threads::SessionInfo,
    utils::{PathSanitizer, is_name_char, word_around, word_indices},
};
use lsp_types::Location;
use ruff_python_ast::visitor::{Visitor, walk_expr};
use ruff_python_ast::{
    Alias, Decorator, ExceptHandler, Expr, Identifier, Parameters, Pattern, Stmt, StmtAnnAssign,
    StmtAssert, StmtAssign, StmtAugAssign, StmtClassDef, StmtFunctionDef, StmtIf, StmtMatch,
    StmtRaise, StmtReturn, StmtTry, StmtTypeAlias, StmtWith, TypeParam, TypeParams,
};
use ruff_text_size::{Ranged, TextRange, TextSize};
use tracing::error;
use crate::utils::HashSet;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum ReferenceTarget {
    Symbols(HashSet<SymbolKey>),
    String(String),
    /// Every class of a model and every name of a model: what the index of a file holds (see [`ReferenceIndexHit`]).
    Models,
    /// Every symbol of this name: what the index of the members of a name holds (see [`MemberFileIndex`]).
    Named(OYarn),
}

/// What a hit of the index of a file references: a class of a model, or the name of a model in a string.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ReferenceIndexKey {
    Class(SymbolKey),
    Model(OYarn),
}

/// A place of a Python file that references a model, as a search for this model alone records it.
///
/// A search for a model evaluates every expression of the files that may use it. The index of a file is what this
/// evaluation finds for every model at once (`ReferenceTarget::Models`): made by the first search that reads the
/// file, kept in `SymbolTable::reference_index` until the file or one of its functions is built again (what it
/// depends on changed), and read by the searches that follow, of this model or of another.
#[derive(Debug, Clone)]
pub struct ReferenceIndexHit {
    pub key: ReferenceIndexKey,
    pub range: lsp_types::Range,
    /// The start of the expression of an attribute, when the range is that of its name (see `evaluation_locations`).
    pub anchor: Option<lsp_types::Position>,
    /// For the name of a model: the classes the expression gave before this string. A search for one of them
    /// has its reference already, and does not read the string (as the search without index).
    pub unless: Option<Box<[SymbolKey]>>,
    /// The file of the place, when it is not the file of the index (found by a build the evaluation needed).
    pub foreign: Option<Box<lsp_types::Uri>>,
}

/// The names `SymbolTable::member_index` keeps, and the places they hold together.
pub const MEMBER_INDEX_NAMES: usize = 32;
pub const MEMBER_INDEX_PLACES: usize = 400_000;

/// The name of the fields and methods searched. `filtered`: the index is made by a visit that passed over the
/// statements that do not spell the name (every target is a field).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MemberIndexKey {
    pub name: OYarn,
    pub filtered: bool,
}

/// An expression of a Python file that gives symbols of the name: the reference of a search for some of them.
#[derive(Debug, Clone)]
pub struct MemberHit {
    pub symbols: Box<[SymbolKey]>,
    pub range: lsp_types::Range,
    /// As `ReferenceIndexHit::anchor`.
    pub anchor: Option<lsp_types::Position>,
    /// As `ReferenceIndexHit::foreign`.
    pub foreign: Option<Box<lsp_types::Uri>>,
}

/// The name in a string literal, and what go-to-definition gives there.
#[derive(Debug, Clone)]
pub struct MemberString {
    pub sources: Box<[SymbolKey]>,
    pub range: lsp_types::Range,
}

/// What the evaluation of a Python file finds for every symbol of a name (`ReferenceTarget::Named`), as a search for
/// some of them records it.
///
/// A search for a field or a method evaluates the files that spell its name. What this evaluation finds is kept
/// per file for every symbol of the name: made by the first search that reads the file, kept in
/// `SymbolTable::member_index` until a file is built again, removed or added (any of them: the index holds symbols,
/// a file built again from its start gets new ones), and read by the searches that follow, of this member or of
/// another of the same name.
#[derive(Debug, Clone, Default)]
pub struct MemberFileIndex {
    pub hits: Vec<MemberHit>,
    pub strings: Vec<MemberString>,
    /// `SymbolTable::member_index_drops` when it was made.
    pub built: u64,
}

impl MemberFileIndex {
    pub fn places(&self) -> usize {
        self.hits.len() + self.strings.len()
    }

    /// Whether a place of the index is a reference of one of `targets`.
    pub fn names(&self, targets: &HashSet<SymbolKey>) -> bool {
        self.hits.iter().any(|hit| hit.symbols.iter().any(|symbol| targets.contains(symbol)))
            || self.strings.iter().any(|string| string.sources.iter().any(|source| targets.contains(source)))
    }
}

#[derive(Debug, Clone, Default)]
pub struct MemberNameIndex {
    pub files: crate::utils::HashMap<SourceFileKey, Arc<MemberFileIndex>>,
    pub places: usize,
    /// `SymbolTable::member_index_reads` at its last read.
    pub last_read: u64,
}

impl ReferenceTarget {
    pub fn as_string(&self) -> Option<&String> {
        match self {
            ReferenceTarget::String(s) => Some(s),
            _ => None,
        }
    }
}

/// What a search of symbols reads in the CSV files: their headers name fields, the cells of the access file models.
#[derive(Clone, Copy)]
struct CsvSearch {
    fields: bool,
    classes: bool,
}

impl CsvSearch {
    /// By all that is searched: a file is read once, whatever the number of declarations that lead to it.
    fn of(session: &mut SessionInfo, definitions: &[GotoSource]) -> Self {
        let symbols: Vec<SymbolKey> = definitions
            .iter()
            .filter_map(|definition| match definition.source {
                GotoSourceType::SymbolKey(symbol) => Some(symbol),
                _ => None,
            })
            .collect();
        Self {
            fields: symbols.iter().any(|&symbol| SymbolTable::is_field(session, symbol)),
            classes: symbols.iter().any(|symbol| symbol.typ() == SymType::CLASS),
        }
    }

    fn reads(self, path: &str) -> bool {
        self.fields || self.classes && CsvAstUtils::is_access(path)
    }
}

/// The declarations a rename changes together.
struct Members<'a> {
    accepts: &'a dyn Fn(&SessionInfo, SymbolKey) -> bool,
    found: Vec<SymbolKey>,
}

pub struct ReferenceFeature {

}

impl ReferenceFeature {
    /// All the references to what is at the position: the code, the strings naming a model, a
    /// field or a method (`_inherit`, `env['...']`, `@api.depends`, routes), the XML and CSV data.
    pub fn get_references(session: &mut SessionInfo, file_symbol: SourceFileKey, file_info: FileInfoKey, line: u32, character: u32) -> Option<Vec<Location>> {
        // symbols do not change during the search (except through builds, that suspend the cache)
        let member_cache = MemberCache::start(session);
        let result = ReferenceFeature::with_safe_points(session, |session| {
            ReferenceFeature::get_references_impl(session, file_symbol, file_info, line, character, None)
        });
        MemberCache::end(session, member_cache);
        result
    }

    /// Run `search` with the safe points of the loading, the rebuild and the visit enabled
    /// (`SyncOdoo::yield_point`). Find References enables them itself (`RequestYield::References`);
    /// for rename and call hierarchy they stop the search when the request is cancelled.
    fn with_safe_points<R>(session: &mut SessionInfo, search: impl FnOnce(&mut SessionInfo) -> R) -> R {
        let outermost = session.sync_odoo.request_yield.is_none();
        if outermost {
            session.sync_odoo.request_yield = Some(RequestYield::CancelOnly);
        }
        let result = search(session);
        if outermost {
            session.sync_odoo.request_yield = None;
            session.sync_odoo.request_abort = None;
        }
        result
    }

    /// The request stopped at a safe point (cancelled, or the documents changed).
    fn stopped(session: &mut SessionInfo) -> bool {
        SyncOdoo::yield_point(session) == Yield::Abort
    }

    /// The references of what is at the position, and of the other declarations of the same members (the overrides),
    /// given too. `None` also when `accepts` refuses one of these declarations.
    pub fn get_references_of_members(
        session: &mut SessionInfo,
        file_symbol: SourceFileKey,
        file_info: FileInfoKey,
        line: u32,
        character: u32,
        accepts: &dyn Fn(&SessionInfo, SymbolKey) -> bool,
    ) -> Option<(Vec<Location>, Vec<SymbolKey>)> {
        let member_cache = MemberCache::start(session);
        let mut declarations = Members { accepts, found: vec![] };
        let result = ReferenceFeature::with_safe_points(session, |session| {
            ReferenceFeature::get_references_impl(session, file_symbol, file_info, line, character, Some(&mut declarations))
        });
        MemberCache::end(session, member_cache);
        result.map(|locations| (locations, declarations.found))
    }

    /// The references of what is at the position that are in the file itself (document
    /// highlight): no other file is read, nor module loaded.
    pub fn get_references_in_file(
        session: &mut SessionInfo,
        file_symbol: SourceFileKey,
        file_info: FileInfoKey,
        line: u32,
        character: u32,
    ) -> Option<Vec<Location>> {
        crate::core::file_mgr::FileMgr::ensure_ast(session, file_info);
        if matches!(session.file_mgr()[file_info].file_info_ast.ast, Ast::JsAst(_)) {
            let path = session.file_mgr()[file_info].uri.clone();
            return ReferenceFeature::get_reference_js(session, file_info, line, character, false).map(|locations| {
                locations
                    .into_iter()
                    .filter(|l| crate::core::file_mgr::FileMgr::uri2pathname(l.uri.as_str()) == path)
                    .collect()
            });
        }
        let member_cache = MemberCache::start(session);
        let def_sources = ReferenceFeature::definition_sources(session, file_symbol, file_info, line, character);
        let mut targets = vec![];
        let symbols: HashSet<SymbolKey> = def_sources
            .iter()
            .flatten()
            .filter_map(|definition| match definition.source {
                GotoSourceType::SymbolKey(symbol)
                    if matches!(
                        symbol.typ(),
                        SymType::CLASS | SymType::FUNCTION | SymType::VARIABLE | SymType::FILE
                    ) =>
                {
                    Some(symbol)
                }
                _ => None,
            })
            .collect();
        if !symbols.is_empty() {
            targets.push(ReferenceTarget::Symbols(symbols));
        }
        for definition in def_sources.iter().flatten() {
            if let GotoSourceType::SymbolKey(source) = definition.source
                && let Some(xml_data_key) = source.as_xml_data_key()
                && let Some(xml_id) = session.st().get_xml_id(xml_data_key)
                && let Some(module) = session
                    .st()
                    .get_file(source)
                    .and_then(|file| session.st().find_module(file))
            {
                targets.push(ReferenceTarget::String(format!(
                    "{}.{}",
                    session.st()[module].dir_name,
                    xml_id
                )));
            }
        }
        let csv = CsvSearch::of(session, def_sources.as_deref().unwrap_or_default());
        let mut locations = vec![];
        for target in targets.iter() {
            match file_symbol {
                SourceFileKey::File(_) | SourceFileKey::PythonPackage(_) | SourceFileKey::Module(_) => {
                    locations.extend(ReferenceFeature::references_in_file(
                        session,
                        file_symbol,
                        file_info,
                        target,
                    ));
                }
                SourceFileKey::XmlFile(xml_file) => {
                    locations.extend(ReferenceFeature::references_in_xml(session, xml_file, file_info, target, true));
                }
                SourceFileKey::CsvFile(csv_file)
                    if matches!(target, ReferenceTarget::String(_)) || csv.reads(&session.st()[csv_file].path) =>
                {
                    locations.extend(ReferenceFeature::references_in_csv(session, csv_file, file_info, target));
                }
                _ => {}
            }
        }
        // the declarations in the file
        for definition in def_sources.iter().flatten() {
            if let GotoSourceType::SymbolKey(source) = definition.source
                && matches!(source.typ(), SymType::CLASS | SymType::FUNCTION | SymType::VARIABLE)
                && session.st().get_file(source) == Some(file_symbol)
            {
                // the name itself: `def name`, `class Name`, the target of the assignment
                if let Some((uri, _, range)) = HierarchyFeature::location(session, source) {
                    locations.push(Location { uri, range });
                }
            }
        }
        MemberCache::end(session, member_cache);
        let path = session.file_mgr()[file_info].uri.clone();
        let mut seen = HashSet::default();
        locations.retain(|l| {
            crate::core::file_mgr::FileMgr::uri2pathname(l.uri.as_str()) == path
                && seen.insert((
                    l.range.start.line,
                    l.range.start.character,
                    l.range.end.line,
                    l.range.end.character,
                ))
        });
        Some(locations)
    }

    /// modules_scope = "dependencies": the modules whose frontend files spell the template name
    /// are loaded (and built), so that its uses are those of "all".
    fn load_modules_mentioning_template(session: &mut SessionInfo, template_name: &str) {
        if session.sync_odoo.module_index.is_some()
            && SyncOdoo::load_modules_mentioning(session, &[template_name.to_string()], true, true, None)
        {
            BuildScheduler::process_rebuilds(session, true);
        }
    }

    /// The references of `target` in an XML file of a module.
    fn references_in_xml(
        session: &mut SessionInfo,
        file_symbol: XmlFileKey,
        file_info: FileInfoKey,
        target: &ReferenceTarget,
        tolerant: bool,
    ) -> Vec<Location> {
        let Some(data) = ReferenceFeature::text_of(session, file_info) else {
            return vec![];
        };
        // the highlight of a file that does not parse is read from its repair; the references that an edit is made of
        // (rename) are read from files that parse
        let mut buffer = String::new();
        if tolerant {
            let Some(tree) = crate::features::xml_repair::parse(&data, &mut buffer) else {
                return vec![];
            };
            return XmlAstReferenceVisitor::search_target(session, file_symbol, tree.document.root_element(), target);
        }
        let Ok(document) = roxmltree::Document::parse(&data) else {
            return vec![];
        };
        XmlAstReferenceVisitor::search_target(session, file_symbol, document.root_element(), target)
    }

    /// The references of `target` in a CSV file of a module.
    fn references_in_csv(
        session: &mut SessionInfo,
        file_symbol: CsvFileKey,
        file_info: FileInfoKey,
        target: &ReferenceTarget,
    ) -> Vec<Location> {
        let Some(data) = ReferenceFeature::text_of(session, file_info) else {
            return vec![];
        };
        let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(data.as_bytes());
        // the model of its records
        let model = Self::csv_model_of(&session.st()[file_symbol].path);
        CsvAstReferenceVisitor::search_target(session, file_symbol, &mut reader, model.as_ref(), target, &data)
    }

    /// The model a CSV data file loads, by its name.
    fn csv_model_of(path: &str) -> Option<OYarn> {
        Path::new(path)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(|stem| crate::oyarn!("{}", crate::utils::csv_model_name(stem)))
    }

    /// The identifier of JavaScript (`[A-Za-z0-9_$]+`) at the position, if any.
    fn identifier_at(session: &SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<String> {
        let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
        Self::word_at(session, file_info, line, character, is_part)
    }

    /// The word of the characters `is_part` accepts at the position, if any: no number.
    fn word_at(
        session: &SessionInfo,
        file_info: FileInfoKey,
        line: u32,
        character: u32,
        is_part: impl Fn(char) -> bool,
    ) -> Option<String> {
        let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
        let text = session.file_mgr()[file_info].text_document()?.contents();
        let (start, end) = word_around(text, offset, is_part);
        let word = &text[start..end];
        (!word.is_empty() && !word.starts_with(|c: char| c.is_ascii_digit())).then(|| word.to_string())
    }

    /// What the position refers to (the definitions to search the references of).
    pub(crate) fn definition_sources(
        session: &mut SessionInfo,
        file_symbol: SourceFileKey,
        file_info: FileInfoKey,
        line: u32,
        character: u32,
    ) -> Option<Vec<crate::features::goto_utils::GotoSource>> {
        Some(match session.file_mgr()[file_info].file_info_ast.ast.kind() {
            AstKind::Pending | AstKind::JsAst => return None,
            AstKind::PythonAst => GotoUtils::get_symbols(
                session,
                GotoRequest::Definition,
                file_symbol,
                file_info,
                line,
                character,
            ),
            AstKind::XmlAst => GotoUtils::get_symbols_xml(session, file_symbol, file_info, line, character),
            AstKind::CsvAst => {
                let mut sources = GotoUtils::get_symbols_csv(session, file_symbol, file_info, line, character);
                // the id of a record is the record
                for source in sources.iter_mut() {
                    if let GotoSourceType::SymbolKey(field @ SymbolKey::XmlField(_)) = source.source
                        && let Some(record @ SymbolKey::XmlRecord(_)) = session.st().parent(field)
                    {
                        source.source = GotoSourceType::SymbolKey(record);
                    }
                }
                sources
            }
        })
    }

    /// The names a reference to one of `definitions` spells: the name of the symbol, also the
    /// model of a class (`env['model']`), the directory of a module, the XML id (unqualified).
    fn spelled_names(session: &SessionInfo, definitions: &[crate::features::goto_utils::GotoSource]) -> Vec<String> {
        let symbols: Vec<SymbolKey> = definitions
            .iter()
            .filter_map(|definition| match definition.source {
                GotoSourceType::SymbolKey(symbol) => Some(symbol),
                _ => None,
            })
            // a local of a function is referenced in its file only
            .filter(|&symbol| {
                !matches!(symbol.typ(), SymType::FUNCTION | SymType::VARIABLE)
                    || session
                        .st()
                        .parent(symbol)
                        .is_none_or(|parent| parent.typ() != SymType::FUNCTION)
            })
            .collect();
        ReferenceFeature::spelled_names_of(session, &symbols)
    }

    /// The names a reference to one of `symbols` spells, see [`Self::spelled_names`].
    pub(crate) fn spelled_names_of(session: &SessionInfo, symbols: &[SymbolKey]) -> Vec<String> {
        let mut names = vec![];
        for &symbol in symbols {
            match symbol.typ() {
                SymType::CLASS => {
                    names.push(session.st().name(symbol).to_string());
                    if let SymbolKey::Class(class) = symbol
                        && let Some(model) = &session.st()[class]._model
                    {
                        names.push(model.name.to_string());
                    }
                }
                SymType::FUNCTION | SymType::VARIABLE | SymType::FILE => {
                    names.push(session.st().name(symbol).to_string())
                }
                SymType::PACKAGE(PackageType::MODULE) => {
                    names.push(session.st()[symbol.unwrap_module_key()].dir_name.to_string())
                }
                SymType::XML_ASSET
                | SymType::XML_DELETE
                | SymType::XML_RECORD
                | SymType::XML_MENUITEM
                | SymType::XML_TEMPLATE => {
                    if let Some(xml_id) = symbol.as_xml_data_key().and_then(|k| session.st().get_xml_id(k)) {
                        names.push(xml_id.rsplit('.').next().unwrap_or(&xml_id).to_string());
                    }
                }
                _ => {}
            }
        }
        names.sort();
        names.dedup();
        names.retain(|n| !n.is_empty());
        names
    }

    /// Whether the references to `def_sources` are found in files that are not validated yet: each
    /// is a field or a method of a model. The search then reads every Python and data file that
    /// spells the name in the modules that see the model, and not only those that the validation
    /// made dependents of the target.
    fn unvalidated_search(session: &mut SessionInfo, def_sources: &[GotoSource]) -> bool {
        !def_sources.is_empty()
            && def_sources.iter().all(|definition| {
                let GotoSourceType::SymbolKey(symbol) = definition.source else {
                    return false;
                };
                let class = match symbol.typ() {
                    SymType::CLASS => Some(symbol),
                    SymType::FUNCTION => session.st().get_in_parents(symbol, &[SymType::CLASS], true),
                    SymType::VARIABLE if SymbolTable::is_field(session, symbol) => {
                        session.st().get_in_parents(symbol, &[SymType::CLASS], true)
                    }
                    _ => None,
                };
                matches!(class, Some(SymbolKey::Class(class)) if session.st()[class]._model.is_some())
                    && session.st().find_module(symbol).is_some()
            })
    }

    /// modules_scope = "dependencies": the modules that can hold a reference to the Python symbols
    /// `def_sources`. A model member is not seen by a module that does not depend on the one
    /// declaring it, an object of another module is imported from it. A symbol in no module
    /// (Odoo itself, a library) can be used by any module, but only the files of the workspace
    /// folders are searched for it: the others record no dependency. None if a definition is of
    /// another kind, a model in no module or in a module that is not in the index: any module
    /// may reference it then.
    fn reference_scope(session: &mut SessionInfo, def_sources: &[GotoSource]) -> Option<crate::core::odoo::ReferenceScope> {
        let mut scope = crate::core::odoo::ReferenceScope {
            targets: Default::default(),
            outside_workspace: false,
            any_module: false,
        };
        for definition in def_sources {
            let GotoSourceType::SymbolKey(symbol) = definition.source else {
                return None;
            };
            let typ = symbol.typ();
            // a package of Python (`odoo.fields` of Odoo 19): nothing is searched for it
            if !matches!(
                typ,
                SymType::CLASS
                    | SymType::FUNCTION
                    | SymType::VARIABLE
                    | SymType::FILE
                    | SymType::PACKAGE(PackageType::PYTHON_PACKAGE)
            ) {
                return None;
            }
            // as the search below: the model whose data files and strings are read
            let class = match typ {
                SymType::CLASS => Some(symbol),
                SymType::FUNCTION => session.st().get_in_parents(symbol, &[SymType::CLASS], true),
                _ if SymbolTable::is_field(session, symbol) => {
                    session.st().get_in_parents(symbol, &[SymType::CLASS], true)
                }
                _ => None,
            };
            let of_model = matches!(class, Some(SymbolKey::Class(class)) if session.st()[class]._model.is_some());
            match session.st().find_module(symbol) {
                Some(module) => {
                    let name = session.st()[module].dir_name.to_string();
                    session.sync_odoo.module_index.as_ref()?.get(&name)?;
                    scope.targets.insert(name);
                }
                // the files that use a model are found through the model, in any module
                None if of_model => return None,
                None => scope.any_module = true,
            }
            scope.outside_workspace |= of_model;
        }
        Some(scope)
    }

    fn get_references_impl(
        session: &mut SessionInfo,
        file_symbol: SourceFileKey,
        file_info: FileInfoKey,
        line: u32,
        character: u32,
        members: Option<&mut Members>,
    ) -> Option<Vec<Location>> {
        crate::core::file_mgr::FileMgr::ensure_ast(session, file_info);
        if matches!(session.file_mgr()[file_info].file_info_ast.ast, Ast::JsAst(_)) {
            // modules_scope = "dependencies": the modules whose JS spells the identifier are
            // loaded, so that the import graph that tsserver searches is that of "all"
            // a registry key is named quoted, not as a word: the modules that spell it so are loaded instead
            let registry_key = registry_keys::js_key_at(session, file_info, line, character);
            if let Some((category, key)) = &registry_key
                && registry_keys::load_modules_naming(session, category, key)
            {
                BuildScheduler::process_rebuilds(session, true);
                if ReferenceFeature::stopped(session) {
                    return None;
                }
                crate::core::file_mgr::FileMgr::ensure_ast(session, file_info);
            }
            if registry_key.is_none()
                && session.sync_odoo.module_index.is_some()
                && let Some(word) = ReferenceFeature::identifier_at(session, file_info, line, character)
                && SyncOdoo::load_modules_mentioning(session, &[word], true, true, None)
            {
                BuildScheduler::process_rebuilds(session, true);
                if ReferenceFeature::stopped(session) {
                    return None;
                }
                crate::core::file_mgr::FileMgr::ensure_ast(session, file_info);
            }
            return ReferenceFeature::get_reference_js(session, file_info, line, character, true);
        }
        // a tour or a client action named in Python: the registrations and the other Python uses of the loaded modules (no module
        // is loaded for it: a tour or an action of a module that is not loaded is not resolved, whatever was asked before)
        if session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().is_some()
            && let Some(locations) = registry_keys::references_python(session, file_info, line, character)
        {
            return Some(locations);
        }
        // a registry key named in a view: its uses in the views and the scripts
        if matches!(file_symbol, SourceFileKey::XmlFile(_)) {
            if let Some((category, key)) = registry_keys::xml_key_at(session, file_info, line, character)
                && registry_keys::load_modules_naming(session, &category, &key)
            {
                BuildScheduler::process_rebuilds(session, true);
                if ReferenceFeature::stopped(session) {
                    return None;
                }
                crate::core::file_mgr::FileMgr::ensure_ast(session, file_info);
            }
            if let Some(locations) = registry_keys::references_xml(session, file_info, line, character) {
                return Some(locations);
            }
        }
        //We want to search for references of the definition, and not the current symbol. Let's use definition feature for that
        // Built without the validation first: it is not awaited for a field or a method of a
        // model (`unvalidated_search`), as after a search that loaded modules
        BuildScheduler::process_rebuilds(session, true);
        if ReferenceFeature::stopped(session) {
            return None;
        }
        // the rebuilds may have evicted the AST of this file again
        crate::core::file_mgr::FileMgr::ensure_ast(session, file_info);
        let mut def_sources = ReferenceFeature::definition_sources(session, file_symbol, file_info, line, character)?;
        // the files validated later are not searched as dependents of the target, but by their text
        let unvalidated = members.is_none() && ReferenceFeature::unvalidated_search(session, &def_sources);
        if !unvalidated {
            BuildScheduler::complete_rebuilds(session);
            if ReferenceFeature::stopped(session) {
                return None;
            }
            crate::core::file_mgr::FileMgr::ensure_ast(session, file_info);
            def_sources = ReferenceFeature::definition_sources(session, file_symbol, file_info, line, character)?;
        }
        // modules_scope = "dependencies": the modules that are not loaded and spell the name of
        // the target are loaded and built, so that their references are found as with "all".
        // The other declarations of a member (`members`) may be in modules not known yet.
        let scope = match members {
            None => ReferenceFeature::reference_scope(session, &def_sources),
            Some(_) => None,
        };
        // A function or a variable is referenced by its name, as a whole word. A class is also
        // referenced without the name of its model (`env.ref('base.be')`): the modules that hold
        // the name in a longer word are loaded too, and those that the loaded modules trigger
        // (`auto_install`), as before
        let named = def_sources.iter().all(|definition| {
            matches!(
                definition.source,
                GotoSourceType::SymbolKey(symbol) if matches!(symbol.typ(), SymType::FUNCTION | SymType::VARIABLE)
            )
        });
        // A search that stopped while it loaded modules left the loading unfinished (the
        // `auto_install` modules): this one finishes it, as if it had loaded the modules itself.
        let unfinished = session.sync_odoo.module_index.is_some()
            && std::mem::take(&mut session.sync_odoo.references_loading_unfinished);
        if session.sync_odoo.module_index.is_some()
            && (SyncOdoo::load_modules_mentioning(
                session,
                &ReferenceFeature::spelled_names(session, &def_sources),
                false,
                named,
                scope.as_ref(),
            ) | unfinished)
        {
            // The `auto_install` modules that these modules trigger do not spell the name: for a
            // function or a variable they are loaded after the answer
            session.sync_odoo.auto_install_deferred = named;
            match unvalidated {
                // the files that use the target are found by their text: validated after the answer
                true => {
                    while BuildScheduler::process_rebuilds(session, true)
                        && !named
                        && !ReferenceFeature::stopped(session)
                        && SyncOdoo::load_triggered_auto_install(session)
                    {}
                }
                // validated too: it makes the files that use the target its dependents
                false => BuildScheduler::complete_rebuilds(session),
            }
            session.sync_odoo.auto_install_deferred = false;
            session.request_delayed_rebuild();
            if ReferenceFeature::stopped(session) {
                session.sync_odoo.references_loading_unfinished = true;
                return None;
            }
            crate::core::file_mgr::FileMgr::ensure_ast(session, file_info);
            def_sources = ReferenceFeature::definition_sources(session, file_symbol, file_info, line, character)?;
        }
        // stopped in the loading of modules that were already created (`pending_modules`)
        if ReferenceFeature::stopped(session) {
            session.sync_odoo.references_loading_unfinished |= !session.sync_odoo.pending_modules.is_empty();
            return None;
        }


        if let Some(members) = members {
            for symbol in def_sources
                .iter()
                .filter_map(|definition| match definition.source {
                    GotoSourceType::SymbolKey(symbol) => Some(symbol),
                    _ => None,
                })
                .collect::<Vec<_>>()
            {
                for member in HierarchyFeature::same_member(session, symbol) {
                    if !members.found.contains(&member) {
                        members.found.push(member);
                    }
                    if !def_sources
                        .iter()
                        .any(|definition| matches!(definition.source, GotoSourceType::SymbolKey(key) if key == member))
                    {
                        def_sources.push(crate::features::goto_utils::GotoSource {
                            source: GotoSourceType::SymbolKey(member),
                            origin_selection_range: None,
                        });
                    }
                }
            }
            if !members.found.iter().all(|&member| (members.accepts)(session, member)) {
                return None;
            }
        }

        let mut locations = Vec::new();
        // A model name resolves to every class of the model, so search all of them in one visit per file
        let target = ReferenceTarget::Symbols(def_sources.iter().filter_map(|definition| match definition.source {
            GotoSourceType::SymbolKey(symbol) if matches!(symbol.typ(), SymType::CLASS | SymType::FUNCTION | SymType::VARIABLE | SymType::FILE) => Some(symbol),
            _ => None,
        }).collect());
        // the name an import gives it here (`import f as g`): the files that spell this one are searched too
        let alias = ReferenceFeature::word_at(session, file_info, line, character, is_name_char)
            .filter(|word| !ReferenceFeature::spelled_names(session, &def_sources).contains(word));
        let mut visited_files = HashSet::default();
        let mut loaded_files = HashSet::default();
        // the searches for the files that nothing makes dependents: many declarations of a member share one
        let mut searched = HashSet::default();
        let csv = CsvSearch::of(session, &def_sources);
        for definition in def_sources.iter() {
            let GotoSourceType::SymbolKey(definition_source) = definition.source else {
                continue;
            };
            match &definition_source.typ() {
                SymType::PACKAGE(PackageType::MODULE) => {
                    let module_key = definition_source.unwrap_module_key();
                    let module_name = session.st()[module_key].name.clone();
                    let modules: Vec<_> = session.sync_odoo.modules.values().copied().collect();
                    for module in modules {
                        if let Some(module) = module.upgrade(session.st()) {
                            if session.st()[module].name == module_name {
                                locations.extend(ReferenceFeature::find_name_in_manifest(session, module));
                            }
                            if session.st()[module].depends.iter().any(|(dep, _range)| dep == &module_name) {
                                locations.extend(ReferenceFeature::find_depend_in_manifest(session, module, &module_name));
                            }
                        }
                    }
                },
                SymType::CLASS | SymType::FUNCTION | SymType::VARIABLE | SymType::FILE => {
                    let mut files_to_check = HashSet::default();

                    files_to_check.insert(file_symbol);

                    if let Some(target_file) = session.st().get_file(definition_source) {
                        files_to_check.extend(ReferenceFeature::importers_through(
                            session,
                            definition_source,
                            target_file,
                            alias.as_deref(),
                        ));
                        // no file depends on itself (libraries and typeshed are not searched)
                        if !session.st().is_external(target_file.into()) {
                            files_to_check.insert(target_file);
                        }
                        let dependents = session.st().dependents(target_file);
                        //take arch and arch_eval dependents
                        for dep_level in [BuildSteps::ARCH, BuildSteps::ARCH_EVAL, BuildSteps::VALIDATION] {
                            for dep_set in dependents[dep_level as usize].iter() {
                                for dep_symbol_key in dep_set.iter_valid(session.st()) {
                                    files_to_check.insert(dep_symbol_key);
                                }
                            }
                        }
                    }
                    //If the symbol is a model, a field, or a method on a model, browse model dependents too
                    let target_typ = definition_source.typ();
                    let class_model_to_check = if target_typ == SymType::CLASS {
                        Some(definition_source)
                    } else if SymbolTable::is_field(session, definition_source) || target_typ == SymType::FUNCTION {
                        session.st().get_in_parents(definition_source, &[SymType::CLASS], true)
                    } else {
                        None
                    };
                    if let Some(SymbolKey::Class(class_model)) = class_model_to_check
                        && let Some(model_data) = session.st()[class_model]._model.as_ref()
                        && let Some(model_key) = session.model_mgr().get_model_key(&model_data.name)
                    {
                        let model = &session.model_mgr()[model_key];
                        files_to_check.extend(model.dependents.iter_valid(session.st()));
                        for symbol in model.get_model_symbols(session.st(), None) {
                            if let Some(file) = session.st().get_file(symbol.into()) {
                                files_to_check.insert(file);
                            }
                        }
                        for symbol in model.get_xml_model_field_symbols(session.st(), None) {
                            if let Some(file) = session.st().get_file(symbol.into()) {
                                files_to_check.insert(file);
                            }
                        }
                    }
                    // A view names a model through a subview, an xpath, `res_model` or `<function model>`, a member
                    // through a mixin or `_inherits`: nothing makes its file a dependent then. The data files of the
                    // modules that see the model and spell the name are searched too. So are the Python files for a
                    // field, which the strings (`related`, domains, `mapped`) and the attributes of records read
                    // without a dependency, and those of a model or a method, which a string names (`'res_model':
                    // 'sale.order'`, `compute='_compute_x'` in a model that inherits it).
                    if let Some(SymbolKey::Class(class_model)) = class_model_to_check
                        && let Some(spelled) = session.st()[class_model]._model.as_ref().map(|model| match target_typ {
                            SymType::CLASS => model.name.to_string(),
                            _ => session.st().name(definition_source).to_string(),
                        })
                        && let Some(declaring) = session.st().find_module(definition_source)
                    {
                        let declaring = session.st()[declaring].dir_name.clone();
                        let is_field = SymbolTable::is_field(session, definition_source);
                        if searched.insert((declaring.clone(), spelled.clone(), is_field, target_typ)) {
                            for module in ReferenceFeature::loaded_modules(session) {
                                if !ModuleSymbol::is_in_deps(session.st(), module, &declaring) {
                                    continue;
                                }
                                let mut files: Vec<SourceFileKey> = session.st()[module]
                                    .data_file_symbols()
                                    .values()
                                    .copied()
                                    .filter(|file| match file {
                                        SourceFileKey::XmlFile(_) => true,
                                        SourceFileKey::CsvFile(file) => csv.reads(&session.st()[*file].path),
                                        _ => false,
                                    })
                                    .collect();
                                files.extend(ReferenceFeature::python_files_of(session, module));
                                let quoted = [format!("'{spelled}'"), format!("\"{spelled}\"")];
                                for file in files
                                    .into_iter()
                                    .filter(|file| !files_to_check.contains(file))
                                    .collect::<Vec<_>>()
                                {
                                    // a Python file that names a model or a method out of a string is a
                                    // dependent, once validated
                                    let in_strings = !is_field
                                        && (!unvalidated || target_typ == SymType::CLASS)
                                        && matches!(
                                            file,
                                            SourceFileKey::File(_)
                                                | SourceFileKey::PythonPackage(_)
                                                | SourceFileKey::Module(_)
                                        );
                                    let spells = session
                                        .file_mgr()
                                        .get_file_info(session.st().file_path(file))
                                        .is_some_and(|info| {
                                            session.file_mgr()[info].text_document().is_some_and(
                                                |document| match in_strings {
                                                    true => {
                                                        quoted
                                                            .iter()
                                                            .any(|quoted| document.contents().contains(quoted.as_str()))
                                                            // a record of the model, by its XML id
                                                            || (unvalidated && document.contents().contains("ref("))
                                                    }
                                                    false => document.contents().contains(spelled.as_str()),
                                                },
                                            )
                                        });
                                    if spells {
                                        files_to_check.insert(file);
                                    }
                                }
                            }
                            for (path, module, text) in ReferenceFeature::loaded_files(session, &declaring, &spelled) {
                                if loaded_files.insert(path.clone()) {
                                    locations.extend(ReferenceFeature::references_in_loaded_file(
                                        session, &path, module, &text, &target,
                                    ));
                                }
                            }
                        }
                    }
                    let target_name = session.st().name(definition_source).clone();
                    for &file in files_to_check.iter() {
                        if ReferenceFeature::stopped(session) {
                            return None;
                        }
                        let Some(dep_file_info) = session.file_mgr().get_file_info(session.st().file_path(file)) else {
                            continue;
                        };
                        // The text may have been evicted from the AST/text cache.
                        // A reference spells the target's name, so skip the files that never contain it. Classes are exceptions, as a `self.env['my.class']` reference it without spelling it, so they are excluded here
                        let spells = |name: &str| {
                            session.file_mgr()[dep_file_info]
                                .text_document()
                                .is_some_and(|td| td.contents().contains(name))
                        };
                        if target_typ != SymType::CLASS
                            && !spells(target_name.as_str())
                            && !alias.as_deref().is_some_and(spells)
                        {
                            continue;
                        }
                        if !visited_files.insert(file) {
                            continue;
                        }
                        match file {
                            SourceFileKey::File(_) | SourceFileKey::PythonPackage(_) | SourceFileKey::Module(_) => {
                                locations.extend(ReferenceFeature::references_in_file(session, file, dep_file_info, &target));
                            },
                            SourceFileKey::XmlFile(xml_file) => {
                                let Some(data) = ReferenceFeature::text_of(session, dep_file_info) else {
                                    continue;
                                };
                                let document = roxmltree::Document::parse(&data);
                                if let Ok(document) = document {
                                    let root = document.root_element();
                                    locations.extend(XmlAstReferenceVisitor::search_target(session, xml_file, root, &target));
                                }
                            },
                            SourceFileKey::CsvFile(csv_file) => {
                                if csv.reads(&session.st()[csv_file].path) {
                                    locations.extend(ReferenceFeature::references_in_csv(
                                        session,
                                        csv_file,
                                        dep_file_info,
                                        &target,
                                    ));
                                }
                            },
                            SourceFileKey::JsFile(_) => { unreachable!("tsserverbridge should have handled js references")}
                        }
                    }
                    if target_typ == SymType::FUNCTION {
                        for name in std::iter::once(target_name.as_str()).chain(alias.as_deref()) {
                            locations.extend(ReferenceFeature::find_hook_in_manifests(
                                session,
                                definition_source,
                                name,
                            ));
                        }
                    }
                    //add definition
                    let sym_typ = definition_source.typ();
                    if matches!(sym_typ, SymType::CLASS | SymType::FUNCTION | SymType::VARIABLE) {
                        let file = session.st().get_file(definition_source).unwrap();
                        let path = session.st().file_path(file);
                        let file_info = session.file_mgr().get_file_info(path);
                        if let Some(file_info) = file_info {
                            let transformed_range = session.file_mgr()[file_info].text_range_to_range(session.st().range(definition_source), session.sync_odoo.encoding);
                            let uri = FileMgr::pathname2uri(path);
                            locations.push(Location {
                                uri,
                                range: transformed_range,
                            });
                        }
                    }
                },
                SymType::XML_ASSET | SymType::XML_DELETE | SymType::XML_RECORD | SymType::XML_MENUITEM | SymType::XML_TEMPLATE => {
                    let xml_data_key = definition_source.as_xml_data_key().unwrap();
                    let xml_id = session.st().get_xml_id(xml_data_key);
                    let Some(xml_id) = xml_id else {continue;};
                    let xml_id_file = session.st().get_file(definition_source).unwrap();
                    let current_module = session.st().find_module(xml_id_file).unwrap();
                    locations.extend(ReferenceFeature::xml_id_references(session, current_module, &xml_id));
                },
                _ => {
                    error!("Unsupported definition source type for reference: {}", definition_source.typ());
                }
            }
        }

        // OWL fallbacks — neither surface is an arena symbol, so the generic path above
        // finds nothing there: a template-name value → template-name references; a
        // `this.member` expression → component-member references (disjoint attribute sets).
        if locations.is_empty()
            && matches!(session.file_mgr()[file_info].file_info_ast.ast, Ast::XmlAst)
        {
            if let Some(owl_refs) = Self::references_xml_owl(session, file_info, line, character) {
                return Some(owl_refs);
            }
            if let Some(owl_refs) = js_references::references_xml_tag(session, file_info, line, character) {
                return Some(owl_refs);
            }
            if let Some(owl_refs) = js_references::references_xml_owl_member(session, file_info, line, character) {
                return Some(owl_refs);
            }
        }

        if locations.is_empty() {
            None
        } else {
            locations.sort_by(|a, b| (a.uri.as_str(), a.range.start.line, a.range.start.character, a.range.end.line, a.range.end.character)
                .cmp(&(b.uri.as_str(), b.range.start.line, b.range.start.character, b.range.end.line, b.range.end.character)));
            locations.dedup();
            Some(locations)
        }
    }

    /// `load`: with modules_scope = "dependencies", the modules that may use a template name are loaded first.
    fn get_reference_js(
        session: &mut SessionInfo,
        file_info: FileInfoKey,
        line: u32,
        character: u32,
        load: bool,
    ) -> Option<Vec<Location>> {
        // A cursor on a `static template = "name"` string is a reference to that
        // *template name*: resolved in-house (complete over t-call/t-inherit/component
        // sites, and no tsserver string-literal noise).
        let encoding = session.sync_odoo.encoding;
        let file_path = session.file_mgr()[file_info].uri.clone();
        let under_cursor = session
            .sync_odoo
            .component_mgr
            .template_refs_by_file(&file_path)
            .find(|template_ref| {
                let range = session.file_mgr()[file_info].text_range_to_range(template_ref.range, encoding);
                Self::position_in_lsp_range(line, character, &range)
            })
            .map(|template_ref| template_ref.t_name.clone());
        if let Some(t_name) = under_cursor {
            if load {
                Self::load_modules_mentioning_template(session, &t_name);
                if Self::stopped(session) {
                    return None;
                }
            }
            let refs = Self::collect_template_name_references(session, &t_name);
            return if refs.is_empty() { None } else { Some(refs) };
        }

        // a registry key: its uses in JS, and in the views for the categories XML names
        if let Some(locations) = registry_keys::references_js(session, file_info, line, character, load) {
            return Some(locations);
        }

        // a field, a method or a key named in a string of an `orm` call
        if let Some(locations) = crate::features::orm_strings::references(session, file_info, line, character) {
            return Some(locations);
        }

        // Everything else: JS references unioned with OWL-template uses, all handled by
        // `js_references` (returns `None` without a tsserver bridge).
        js_references::references_js_owl(session, file_info, line, character)
    }

    // @todo-ref: move these 3 methods to a dedicated js_references file ??
    /// Find-references for an OWL/QWeb *template name* under the cursor (a `t-name` /
    /// `t-call` / `t-inherit` value); defers to [`collect_template_name_references`].
    fn references_xml_owl(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<Vec<Location>> {
        let encoding = session.sync_odoo.encoding;
        let data = session.file_mgr()[file_info].text_document()?.contents();
        let offset = session.file_mgr()[file_info].position_to_offset(line, character, encoding);

        // a file that does not parse is read after the repair of `xml_repair`
        let mut buffer = String::new();
        let tree = crate::features::xml_repair::parse(data, &mut buffer)?;
        let (_attr_name, template_name, _range) =
            DefinitionFeature::find_template_name_attr(tree.document.root_element(), offset)?;

        Self::load_modules_mentioning_template(session, &template_name);
        if Self::stopped(session) {
            return None;
        }
        let locations = Self::collect_template_name_references(session, &template_name);
        if locations.is_empty() { None } else { Some(locations) }
    }

    /// Whether an LSP position falls within `range` (end-inclusive, matching the cursor
    /// hit-test used for the `static template` string).
    fn position_in_lsp_range(line: u32, character: u32, range: &lsp_types::Range) -> bool {
        let after_start = line > range.start.line
            || (line == range.start.line && character >= range.start.character);
        let before_end = line < range.end.line
            || (line == range.end.line && character <= range.end.character);
        after_start && before_end
    }

    /// Collect every reference to an OWL/QWeb template *name*: the `<t t-name>` declaration,
    /// JS `static template` sites, XML `t-call` / `t-inherit` sites. Dynamic `t-call="{{…}}"`
    /// values never string-equal a literal name.
    fn collect_template_name_references(session: &SessionInfo, template_name: &str) -> Vec<Location> {
        let encoding = session.sync_odoo.encoding;
        let mut locations = Vec::new();

        // XML sites: no reverse index exists, so scan every template symbol. Collect the
        // hits first to release the `&SymbolTable` borrow before the `&mut` conversions.
        let mut xml_hits: Vec<(XmlFileKey, TextRange)> = Vec::new();
        // @todo: consider building a reverse index for template-name →
        // template-symbol, to avoid scanning every template symbol in the
        // workspace for every reference request. Then drop the
        // `iter_xml_templates` method and use the index here.
        for (_key, tmpl) in session.st().iter_xml_templates() {
            let XmlDataParent::XmlFile(xml_file) = tmpl.parent() else { continue; };
            if let Some((name, range)) = tmpl.t_name.as_ref() && name == template_name {
                xml_hits.push((xml_file, *range));
            }
            for (name, range) in tmpl.t_calls.iter() {
                if name.as_str() == template_name {
                    xml_hits.push((xml_file, *range));
                }
            }
            if let Some((name, range)) = tmpl.t_inherit.as_ref() && name.as_str() == template_name {
                xml_hits.push((xml_file, *range));
            }
        }
        for (xml_file, range) in xml_hits {
            let path = session.st()[xml_file].path.clone();
            let Some(dep_fi) = session.file_mgr().get_file_info(&path) else { continue; };
            let lsp_range = session.file_mgr()[dep_fi].text_range_to_range(range, encoding);
            locations.push(Location { uri: FileMgr::pathname2uri(&path), range: lsp_range });
        }

        // JS sites
        for descriptor in session.sync_odoo.component_mgr.components_by_template(template_name) {
            let Some(template_ref) = &descriptor.template else { continue };
            let path = &descriptor.file_path;
            let Some(fi) = session.file_mgr().get_file_info(path) else { continue };
            let range = session.file_mgr()[fi].text_range_to_range(template_ref.range, encoding);
            locations.push(Location { uri: FileMgr::pathname2uri(path), range });
        }

        locations
    }

    /// The key of the index of members a search for `reference_target` reads: fields and methods of one name.
    fn member_index_key(session: &mut SessionInfo, reference_target: &ReferenceTarget) -> Option<MemberIndexKey> {
        let ReferenceTarget::Symbols(targets) = reference_target else { return None };
        if !session.sync_odoo.reference_index {
            return None;
        }
        let name = session.st().try_name(*targets.iter().next()?)?.clone();
        if !targets.iter().all(|&target| {
            ReferenceFeature::is_field_or_method(session, target) && session.st().try_name(target) == Some(&name)
        }) {
            return None;
        }
        let filtered = targets.iter().all(|&target| SymbolTable::is_field(session, target));
        Some(MemberIndexKey { name, filtered })
    }

    fn references_in_file(session: &mut SessionInfo, file_symbol: SourceFileKey, file_info: FileInfoKey, reference_target: &ReferenceTarget) -> Vec<Location> {
        // fields and methods are read from the index of the file, if it has one: nothing of the file is read
        // when it holds none of them
        let member_key = ReferenceFeature::member_index_key(session, reference_target);
        let mut member_index = None;
        if let (Some(key), ReferenceTarget::Symbols(targets)) = (member_key.as_ref(), reference_target) {
            member_index = session.st_mut().member_index_of(key, file_symbol);
            if member_index.as_ref().is_some_and(|index| !index.names(targets)) {
                return vec![];
            }
        }
        // Rebuild an AST evicted from the AST cache (no-op for external files, whose
        // FileInfo is dropped after validation and which are thus not here).
        if !session.file_mgr()[file_info].file_info_ast.ast.is_built() {
            FileInfo::prepare_ast(session, file_info);
        }
        let Some(py_ast) = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned() else { //filter modules with only manifest or file outside of workspace
            return vec![];
        };
        // a field has no other name: only the statements that spell it are evaluated
        let spelled = match reference_target {
            ReferenceTarget::Symbols(targets)
                if member_index.is_none() && targets.iter().all(|&target| SymbolTable::is_field(session, target)) =>
            {
                let names: Vec<String> = targets
                    .iter()
                    .map(|&target| session.st().name(target).to_string())
                    .collect();
                session.file_mgr()[file_info]
                    .text_document()
                    .map(|text| (names, text.contents().to_string()))
            }
            _ => None,
        };
        // the classes of models are read from the index of the file
        let indexed = match reference_target {
            ReferenceTarget::Symbols(targets) if session.sync_odoo.reference_index && !targets.is_empty() => {
                targets.iter().all(|target| matches!(target, SymbolKey::Class(class) if session.st()[*class]._model.is_some()))
            }
            _ => false,
        };
        let mut member_strings: Option<Vec<Location>> = None;
        let (file_info, scopes, mut hits) = if indexed {
            let ReferenceTarget::Symbols(targets) = reference_target else { unreachable!() };
            let index = ReferenceFeature::file_index(session, file_symbol, &py_ast);
            let models: HashSet<OYarn> = targets.iter().filter_map(|target| match target {
                SymbolKey::Class(class) => session.st()[*class]._model.as_ref().map(|model| model.name.clone()),
                _ => None,
            }).collect();
            let uri = FileMgr::pathname2uri(session.st().file_path(file_symbol));
            let mut hits: Vec<(Location, Option<lsp_types::Position>)> = vec![];
            for hit in index.iter() {
                let found = match &hit.key {
                    ReferenceIndexKey::Class(class) => targets.contains(class),
                    ReferenceIndexKey::Model(model) => {
                        models.contains(model)
                            && !hit.unless.as_ref().is_some_and(|classes| classes.iter().any(|class| targets.contains(class)))
                    }
                };
                if !found {
                    continue;
                }
                let location = Location { uri: hit.foreign.as_deref().cloned().unwrap_or_else(|| uri.clone()), range: hit.range };
                // an expression that gives two classes of the model is one reference
                if !hits.iter().rev().take(4).any(|(other, anchor)| *other == location && *anchor == hit.anchor) {
                    hits.push((location, hit.anchor));
                }
            }
            let file_info = match session.file_mgr().get_file_info(session.st().file_path(file_symbol)) {
                Some(info) if info == file_info => file_info,
                _ => crate::core::file_mgr::FileMgr::get_or_recreate_file_info(session, file_symbol).0,
            };
            let scopes = ReferenceFeature::scopes_of(session, file_info, py_ast.get_stmts(), reference_target);
            (file_info, scopes, hits)
        } else if let (Some(key), ReferenceTarget::Symbols(targets)) = (member_key.as_ref(), reference_target) {
            let (index, file_info) = match member_index {
                Some(index) => (index, file_info),
                None => ReferenceFeature::member_file_index(session, file_symbol, file_info, &py_ast, key, spelled),
            };
            let uri = FileMgr::pathname2uri(session.st().file_path(file_symbol));
            let hits = index.hits.iter()
                .filter(|hit| hit.symbols.iter().any(|symbol| targets.contains(symbol)))
                .map(|hit| (Location { uri: hit.foreign.as_deref().cloned().unwrap_or_else(|| uri.clone()), range: hit.range }, hit.anchor))
                .collect();
            let uri = FileMgr::pathname2uri(&session.file_mgr()[file_info].uri);
            member_strings = Some(index.strings.iter()
                .filter(|string| string.sources.iter().any(|source| targets.contains(source)))
                .map(|string| Location { uri: uri.clone(), range: string.range })
                .collect());
            let scopes = ReferenceFeature::scopes_of(session, file_info, py_ast.get_stmts(), reference_target);
            (file_info, scopes, hits)
        } else {
            let mut visitor = ReferenceVisitor {
                sym_stack: vec![],
                spelled,
            };
            session.sync_odoo.evaluation_locations = vec![];
            session.sync_odoo.evaluation_search = Some(reference_target.clone());
            visitor.browse_file(session, file_symbol, py_ast.get_stmts());
            // what was evaluated may have built a copy of the file in another entry (the entry of an open file that its
            // module does not import), which drops the FileInfo of a file out of the workspace: it is read again
            let file_info = match session.file_mgr().get_file_info(session.st().file_path(file_symbol)) {
                Some(info) if info == file_info => file_info,
                _ => crate::core::file_mgr::FileMgr::get_or_recreate_file_info(session, file_symbol).0,
            };
            let scopes = ReferenceFeature::scopes_of(session, file_info, py_ast.get_stmts(), reference_target);
            if let Some((scopes, text)) = scopes.as_ref() {
                for expr in scopes.string_annotations(text) {
                    let scope = session.st().get_scope_symbol(file_symbol, expr.start().to_u32(), false);
                    Evaluation::eval_from_ast(session, &expr, scope, &TextSize::new(u32::MAX), false, &mut vec![]);
                }
            }
            session.sync_odoo.evaluation_search = None;
            (file_info, scopes, std::mem::take(&mut session.sync_odoo.evaluation_locations))
        };
        // Innermost expressions are analyzed first: of the hits starting at one position (`Thing()` around `Thing`) the
        // first is the most specific token. The names of attributes are all kept: `a.x.x` holds two references of `x`,
        // both in expressions starting at `a`.
        let start = |(location, anchor): &(Location, Option<lsp_types::Position>)| {
            let position = anchor.unwrap_or(location.range.start);
            (position.line, position.character)
        };
        hits.sort_by(|a, b| (a.0.uri.as_str(), start(a)).cmp(&(b.0.uri.as_str(), start(b))));
        let mut locations: Vec<Location> = vec![];
        let mut index = 0;
        while index < hits.len() {
            let end = index
                + hits[index..]
                    .iter()
                    .take_while(|hit| hit.0.uri == hits[index].0.uri && start(hit) == start(&hits[index]))
                    .count();
            let group = &hits[index..end];
            if group.iter().any(|(_, anchor)| anchor.is_some()) {
                for (location, _) in group.iter().filter(|(_, anchor)| anchor.is_some()) {
                    if !locations.contains(location) {
                        locations.push(location.clone());
                    }
                }
            } else {
                locations.push(group[0].0.clone());
            }
            index = end;
        }
        if let Some((scopes, _)) = scopes.as_ref() {
            ReferenceFeature::retain_bound(
                session,
                file_symbol,
                file_info,
                scopes,
                reference_target,
                &mut locations,
            );
        }
        ReferenceFeature::retain_model_names(session, file_info, py_ast.get_stmts(), reference_target, &mut locations);
        match member_strings {
            Some(strings) => locations.extend(strings),
            None => locations.extend(ReferenceFeature::references_in_strings(
                session,
                file_symbol,
                file_info,
                py_ast.get_stmts(),
                reference_target,
            )),
        }
        locations.extend(ReferenceFeature::models_in_routes(session, file_info, py_ast.get_stmts(), reference_target));
        locations.sort_by(|a, b| (a.uri.as_str(), a.range.start.line, a.range.start.character)
            .cmp(&(b.uri.as_str(), b.range.start.line, b.range.start.character)));
        locations.dedup();
        locations
    }

    /// The index of the file for the members named as `key` says (see [`MemberFileIndex`]), made by the visit a
    /// search for them makes, with every symbol of the name for target. With the FileInfo of the file after it.
    fn member_file_index(
        session: &mut SessionInfo,
        file_symbol: SourceFileKey,
        file_info: FileInfoKey,
        py_ast: &Arc<IndexedModule>,
        key: &MemberIndexKey,
        spelled: Option<(Vec<String>, String)>,
    ) -> (Arc<MemberFileIndex>, FileInfoKey) {
        // symbols may change while the index is made (a build the evaluation needs): it is then not kept
        let built = session.st().member_index_drops;
        let mut visitor = ReferenceVisitor { sym_stack: vec![], spelled };
        let outer = std::mem::take(&mut session.sync_odoo.evaluation_members);
        let outer_file = session.sync_odoo.evaluation_index_file.replace(file_symbol);
        session.sync_odoo.evaluation_search = Some(ReferenceTarget::Named(key.name.clone()));
        visitor.browse_file(session, file_symbol, py_ast.get_stmts());
        // as in `references_in_file`: the FileInfo may have been dropped by what was evaluated
        let file_info = match session.file_mgr().get_file_info(session.st().file_path(file_symbol)) {
            Some(info) if info == file_info => file_info,
            _ => crate::core::file_mgr::FileMgr::get_or_recreate_file_info(session, file_symbol).0,
        };
        let text = session.file_mgr()[file_info].text_document().map(|text| text.contents().to_string());
        if let Some(text) = text.filter(|text| text.contains(key.name.as_str())) {
            let scopes = PythonScopes::new(py_ast.get_stmts(), &text);
            for expr in scopes.string_annotations(&text) {
                let scope = session.st().get_scope_symbol(file_symbol, expr.start().to_u32(), false);
                Evaluation::eval_from_ast(session, &expr, scope, &TextSize::new(u32::MAX), false, &mut vec![]);
            }
        }
        session.sync_odoo.evaluation_search = None;
        session.sync_odoo.evaluation_index_file = outer_file;
        let mut hits = std::mem::replace(&mut session.sync_odoo.evaluation_members, outer);
        hits.shrink_to_fit();
        let names = HashSet::from_iter([key.name.to_string()]);
        let mut strings: Vec<MemberString> = ReferenceFeature::strings_naming(session, file_symbol, file_info, py_ast.get_stmts(), &names)
            .into_iter()
            .map(|(range, sources)| MemberString { sources: sources.into(), range })
            .collect();
        strings.shrink_to_fit();
        let index = Arc::new(MemberFileIndex { hits, strings, built });
        session.st_mut().keep_member_index(key, file_symbol, index.clone());
        (index, file_info)
    }

    /// The places of a Python file that reference a model, of every model (see [`ReferenceIndexHit`]): read from
    /// the index, made here if the file has none, by the visit a search makes with every model for target.
    pub fn file_index(
        session: &mut SessionInfo,
        file_symbol: SourceFileKey,
        py_ast: &Arc<IndexedModule>,
    ) -> Arc<Vec<ReferenceIndexHit>> {
        if let Some(index) = session.st().reference_index.get(&file_symbol) {
            return index.clone();
        }
        // the file may be reset while its index is made (a build the evaluation needs): it is then not kept
        let resets = session.st().reference_index_resets;
        let mut visitor = ReferenceVisitor { sym_stack: vec![], spelled: None };
        let outer = std::mem::take(&mut session.sync_odoo.evaluation_index);
        let outer_file = session.sync_odoo.evaluation_index_file.replace(file_symbol);
        session.sync_odoo.evaluation_search = Some(ReferenceTarget::Models);
        visitor.browse_file(session, file_symbol, py_ast.get_stmts());
        let text = session
            .file_mgr()
            .get_file_info(session.st().file_path(file_symbol))
            .and_then(|info| session.file_mgr()[info].text_document().map(|text| text.contents().to_string()));
        if let Some(text) = text {
            let scopes = PythonScopes::new(py_ast.get_stmts(), &text);
            for expr in scopes.string_annotations(&text) {
                let scope = session.st().get_scope_symbol(file_symbol, expr.start().to_u32(), false);
                Evaluation::eval_from_ast(session, &expr, scope, &TextSize::new(u32::MAX), false, &mut vec![]);
            }
        }
        session.sync_odoo.evaluation_search = None;
        session.sync_odoo.evaluation_index_file = outer_file;
        let mut index = std::mem::replace(&mut session.sync_odoo.evaluation_index, outer);
        index.shrink_to_fit();
        let index = Arc::new(index);
        session.st_mut().keep_reference_index(file_symbol, index.clone(), resets);
        index
    }

    /// The scopes of a file, and its text, if it spells the name of a target.
    fn scopes_of(
        session: &SessionInfo,
        file_info: FileInfoKey,
        stmts: &[Stmt],
        reference_target: &ReferenceTarget,
    ) -> Option<(PythonScopes, String)> {
        let ReferenceTarget::Symbols(targets) = reference_target else {
            return None;
        };
        let text = session.file_mgr()[file_info].text_document()?.contents();
        let spells = targets
            .iter()
            .any(|&target| text.contains(session.st().name(target).as_str()));
        spells.then(|| (PythonScopes::new(stmts, text), text.to_string()))
    }

    /// Leaves out the names of another scope: `total = 0` in a function is no reference of the `total` of the file.
    fn retain_bound(
        session: &SessionInfo,
        file_symbol: SourceFileKey,
        file_info: FileInfoKey,
        scopes: &PythonScopes,
        reference_target: &ReferenceTarget,
        locations: &mut Vec<Location>,
    ) {
        let ReferenceTarget::Symbols(targets) = reference_target else {
            return;
        };
        let names: HashSet<String> = targets
            .iter()
            .map(|&target| session.st().name(target).to_string())
            .collect();
        let declared: HashSet<(String, usize)> = targets
            .iter()
            .filter(|&&target| {
                matches!(
                    target,
                    SymbolKey::Class(_) | SymbolKey::Function(_) | SymbolKey::Variable(_)
                ) && session.st().get_file(target) == Some(file_symbol)
            })
            .filter_map(|&target| {
                let name = session.st().name(target).to_string();
                scopes
                    .declaration_scope(&name, session.st().range(target))
                    .map(|scope| (name, scope))
            })
            .collect();
        let uri = FileMgr::pathname2uri(&session.file_mgr()[file_info].uri);
        locations.retain(|location| {
            // found by a build the search needed: it is no place of this file
            if location.uri != uri {
                return true;
            }
            let start = session.file_mgr()[file_info].position_to_offset(
                location.range.start.line,
                location.range.start.character,
                session.sync_odoo.encoding,
            );
            let Some(occurrence) = scopes.at(TextSize::new(start as u32)) else {
                return true;
            };
            if !names.contains(&occurrence.name) || scopes.is_read_in_class(occurrence) {
                return true;
            }
            let Some(scope) = scopes.binding(occurrence) else {
                return true;
            };
            declared.contains(&(occurrence.name.clone(), scope))
                || scopes.may_be_star_imported(scope, &occurrence.name)
                || scopes
                    .bound_to(scope, &occurrence.name)
                    .any(|other| other.kind.is_unaliased_import() || other.kind == NameKind::ImportAlias)
        });
    }

    /// Leaves out the strings spelled as a model that stand where no model is named: of a model of one word (`'note'`),
    /// a value, a key, the name of a field; of any, the code of a sequence, an XML id. And the models spelled as an XML
    /// id.
    fn retain_model_names(
        session: &SessionInfo,
        file_info: FileInfoKey,
        stmts: &[Stmt],
        reference_target: &ReferenceTarget,
        locations: &mut Vec<Location>,
    ) {
        let (is_model, one_word) = match reference_target {
            ReferenceTarget::Symbols(targets) => {
                let models: Vec<bool> = targets
                    .iter()
                    .filter_map(|target| match target {
                        SymbolKey::Class(class) => session.st()[*class]
                            ._model
                            .as_ref()
                            .map(|model| !model.name.contains('.')),
                        _ => None,
                    })
                    .collect();
                (!models.is_empty(), models.contains(&true))
            }
            ReferenceTarget::String(_) | ReferenceTarget::Models | ReferenceTarget::Named(_) => (false, false),
        };
        if locations.is_empty() || !is_model && matches!(reference_target, ReferenceTarget::Symbols(_)) {
            return;
        }
        use ruff_python_ast::visitor::Visitor;
        let mut names = ModelNames::default();
        for stmt in stmts {
            names.visit_stmt(stmt);
        }
        let uri = FileMgr::pathname2uri(&session.file_mgr()[file_info].uri);
        locations.retain(|location| {
            // found by a build the search needed: it is no place of this file
            if location.uri != uri {
                return true;
            }
            let start = session.file_mgr()[file_info].position_to_offset(
                location.range.start.line,
                location.range.start.character,
                session.sync_odoo.encoding,
            );
            let start = TextSize::new(start as u32);
            match is_model {
                true => {
                    !names.others.contains(&start)
                        && (!one_word || !names.strings.contains(&start) || names.named.contains(&start))
                }
                false => !names.named.contains(&start),
            }
        });
    }

    /// Whether `target` is a field or a method: declared in a class, or assigned by a method (`self.x = …`), that
    /// `getattr` names.
    fn is_field_or_method(session: &SessionInfo, target: SymbolKey) -> bool {
        let st = session.st();
        matches!(target.typ(), SymType::VARIABLE | SymType::FUNCTION)
            && (st.parent(target).is_some_and(|parent| parent.typ() == SymType::CLASS)
                || matches!(target, SymbolKey::Variable(variable)
                    if st.ext_symbol_target(variable).is_some_and(|of| of.typ() == SymType::CLASS)))
    }

    /// A field or a method named in a string (`[('partner_id.name', ...)]`, `@api.depends('x')`,
    /// `related='a.b'`, `mapped('x')`): each occurrence of the name in a string literal is
    /// resolved as go-to-definition resolves it there.
    fn references_in_strings(
        session: &mut SessionInfo,
        file_symbol: SourceFileKey,
        file_info: FileInfoKey,
        stmts: &[Stmt],
        reference_target: &ReferenceTarget,
    ) -> Vec<Location> {
        let ReferenceTarget::Symbols(targets) = reference_target else {
            return vec![];
        };
        // members of a class: fields and methods
        let names: HashSet<String> = targets.iter()
            .filter(|&&target| ReferenceFeature::is_field_or_method(session, target))
            .map(|&target| session.st().name(target).to_string())
            .collect();
        if names.is_empty() {
            return vec![];
        }
        let strings = ReferenceFeature::strings_naming(session, file_symbol, file_info, stmts, &names);
        let uri = FileMgr::pathname2uri(&session.file_mgr()[file_info].uri);
        strings
            .into_iter()
            .filter(|(_, sources)| sources.iter().any(|source| targets.contains(source)))
            .map(|(range, _)| Location { uri: uri.clone(), range })
            .collect()
    }

    /// Each occurrence of one of `names` in a string literal of the file where go-to-definition gives symbols,
    /// with them.
    fn strings_naming(
        session: &mut SessionInfo,
        file_symbol: SourceFileKey,
        file_info: FileInfoKey,
        stmts: &[Stmt],
        names: &HashSet<String>,
    ) -> Vec<(lsp_types::Range, Vec<SymbolKey>)> {
        use ruff_python_ast::visitor::{self, Visitor};
        struct Strings(Vec<TextRange>);
        impl<'a> Visitor<'a> for Strings {
            fn visit_expr(&mut self, expr: &'a Expr) {
                if let Expr::StringLiteral(s) = expr {
                    self.0.push(s.range());
                }
                visitor::walk_expr(self, expr);
            }
        }
        let mut strings = Strings(vec![]);
        for stmt in stmts {
            strings.visit_stmt(stmt);
        }
        let Some(text) = session.file_mgr()[file_info]
            .text_document()
            .map(|td| td.contents().to_string())
        else {
            return vec![];
        };
        let mut found = vec![];
        for range in strings.0 {
            let Some(literal) = text.get(range.start().to_usize()..range.end().to_usize()) else {
                continue;
            };
            for name in names.iter() {
                for index in word_indices(literal, name) {
                    let start = range.start().to_u32() + index as u32;
                    // inside the name: after its first character, which may take several bytes
                    let inside = start + name.chars().next().map_or(0, char::len_utf8) as u32;
                    let position = session.file_mgr()[file_info].offset_to_position(inside, session.sync_odoo.encoding);
                    let sources: Vec<SymbolKey> = GotoUtils::get_symbols(
                        session,
                        GotoRequest::Definition,
                        file_symbol,
                        file_info,
                        position.line,
                        position.character,
                    )
                    .iter()
                    .filter_map(|source| match source.source {
                        GotoSourceType::SymbolKey(symbol) => Some(symbol),
                        _ => None,
                    })
                    .collect();
                    if !sources.is_empty() {
                        let name_range = TextRange::at(TextSize::new(start), TextSize::new(name.len() as u32));
                        let range = session.file_mgr()[file_info].text_range_to_range(name_range, session.sync_odoo.encoding);
                        found.push((range, sources));
                    }
                }
            }
        }
        found
    }

    /// The models of the converters of routes (`'/shop/<model("product.template"):product>'`).
    fn models_in_routes(
        session: &SessionInfo,
        file_info: FileInfoKey,
        stmts: &[Stmt],
        reference_target: &ReferenceTarget,
    ) -> Vec<Location> {
        use ruff_python_ast::visitor::{self, Visitor};
        struct Routes<'a>(Vec<&'a ruff_python_ast::ExprStringLiteral>);
        impl<'a> Visitor<'a> for Routes<'a> {
            fn visit_expr(&mut self, expr: &'a Expr) {
                match expr {
                    Expr::StringLiteral(string) if string.value.to_str().contains("<model(") => self.0.push(string),
                    _ => visitor::walk_expr(self, expr),
                }
            }
        }
        let ReferenceTarget::Symbols(targets) = reference_target else {
            return vec![];
        };
        let names: HashSet<String> = targets
            .iter()
            .filter_map(|target| match target {
                SymbolKey::Class(class) => session.st()[*class]._model.as_ref().map(|model| model.name.to_string()),
                _ => None,
            })
            .collect();
        let spelled = session.file_mgr()[file_info]
            .text_document()
            .is_some_and(|document| document.contents().contains("<model("));
        if names.is_empty() || !spelled {
            return vec![];
        }
        let mut routes = Routes(vec![]);
        for stmt in stmts {
            routes.visit_stmt(stmt);
        }
        let mut locations = vec![];
        for string in routes.0 {
            for (model, start) in AstUtils::route_models(string.value.to_str()) {
                if names.contains(model)
                    && let Some(range) = AstUtils::range_in_file(string, start, start + model.len())
                {
                    locations.push(Location {
                        uri: FileMgr::pathname2uri(&session.file_mgr()[file_info].uri),
                        range: session.file_mgr()[file_info].text_range_to_range(range, session.sync_odoo.encoding),
                    });
                }
            }
        }
        locations
    }

    /// The text of a file, unless it cannot be read (it is not UTF-8).
    fn text_of(session: &SessionInfo, file_info: FileInfoKey) -> Option<String> {
        session.file_mgr()[file_info]
            .text_document()
            .map(|document| document.contents().to_string())
    }

    /// The modules that are loaded.
    pub(crate) fn loaded_modules(session: &SessionInfo) -> Vec<ModuleKey> {
        let modules = session.sync_odoo.modules.values();
        modules.filter_map(|module| module.upgrade(session.st())).collect()
    }

    /// The XML ids of fields and of values of selections (`field_<model>__<field>`) that the files of the modules
    /// spell.
    pub(crate) fn generated_ids(session: &SessionInfo) -> Vec<String> {
        let mut found: HashSet<String> = HashSet::default();
        let mut read = |text: &str| {
            for prefix in ["field_", "selection__"] {
                for (index, _) in text.match_indices(prefix) {
                    if text[..index].ends_with(is_name_char) {
                        continue;
                    }
                    let rest = &text[index..];
                    let id = &rest[..rest.find(|c: char| !is_name_char(c)).unwrap_or(rest.len())];
                    if id[prefix.len()..].contains("__") && !found.contains(id) {
                        found.insert(id.to_string());
                    }
                }
            }
        };
        for module in ReferenceFeature::loaded_modules(session) {
            let data = session.st()[module].data_file_symbols().values().copied();
            for file in data.chain(ReferenceFeature::python_files_of(session, module)) {
                if let Some(text) = session
                    .file_mgr()
                    .get_file_info(session.st().file_path(file))
                    .and_then(|info| session.file_mgr()[info].text_document())
                {
                    read(text.contents());
                }
            }
        }
        for (_, path) in session.st().dynamic_xml_ids.loaded_files() {
            if let Some(text) = crate::core::dynamic_xml_ids::DynamicXmlIds::text_of_file(session, &path) {
                read(&text);
            }
        }
        let mut found: Vec<String> = found.into_iter().collect();
        found.sort();
        found
    }

    /// The uses of the XML id `xml_id` of `current_module` (unqualified): in the data files of the
    /// modules depending on it, and in their Python files that spell it.
    pub(crate) fn xml_id_references(
        session: &mut SessionInfo,
        current_module: ModuleKey,
        xml_id: &str,
    ) -> Vec<Location> {
        let mut locations = vec![];
        // we do not have any dependency for xml-id usage. So let's search in the current module and all modules that
        // depend on it.
        let data_module_name = session.st()[current_module].dir_name.clone();
        let mut files_to_process = HashSet::default();
        //TODO do not process all modules in the dep tree, but use dependencies on XML files when we will have them
        let modules: Vec<_> = session.sync_odoo.modules.values().copied().collect();
        for module in modules {
            let Some(module) = module.upgrade(session.st()) else {
                continue;
            };
            let name = &session.st()[current_module].name;
            if ModuleSymbol::is_in_deps(session.st(), module, name) {
                for &data in session.st()[module].data_file_symbols().values() {
                    files_to_process.insert(data);
                }
                // the Python code naming the id in a string (`groups=`, `has_group`,
                // `env.ref`) has no dependency on its file
                files_to_process.extend(ReferenceFeature::python_files_of(session, module));
            }
        }
        //add python dependencies
        let dependents = session.st()[current_module].dependents();
        for dep_level in [BuildSteps::ARCH, BuildSteps::ARCH_EVAL] {
            for dep_set in dependents[dep_level as usize].iter() {
                for dep_symbol_key in dep_set.iter_valid(session.st()) {
                    files_to_process.insert(dep_symbol_key);
                }
            }
        }
        let target = ReferenceTarget::String(format!("{}.{}", data_module_name, xml_id));
        for (path, module, text) in ReferenceFeature::loaded_files(session, &data_module_name, xml_id) {
            locations.extend(ReferenceFeature::references_in_loaded_file(
                session, &path, module, &text, &target,
            ));
        }
        for source_file in files_to_process {
            if session.sync_odoo.is_request_cancelled() {
                break;
            }
            let file_info = session.file_mgr().get_file_info(session.st().file_path(source_file));
            if let Some(file_info) = file_info {
                // a file names an id it spells
                let spells_id = session.file_mgr()[file_info]
                    .text_document()
                    .is_some_and(|document| document.contents().contains(xml_id));
                if !spells_id {
                    continue;
                }
                match source_file {
                    SourceFileKey::File(_) | SourceFileKey::PythonPackage(_) | SourceFileKey::Module(_) => {
                        locations.extend(ReferenceFeature::references_in_file(
                            session,
                            source_file,
                            file_info,
                            &target,
                        ));
                    }
                    SourceFileKey::XmlFile(xml_file) => {
                        locations.extend(ReferenceFeature::references_in_xml(session, xml_file, file_info, &target, false));
                    }
                    SourceFileKey::CsvFile(csv_file) => {
                        locations.extend(ReferenceFeature::references_in_csv(session, csv_file, file_info, &target));
                    }
                    SourceFileKey::JsFile(_) => {
                        unreachable!("tsserverbridge should have handled js references")
                    }
                }
            }
        }
        locations
    }

    /// The files that depend on `file` at one of `steps`, once for each.
    fn dependents_at<'a>(
        st: &'a SymbolTable,
        file: SourceFileKey,
        steps: &'a [BuildSteps],
    ) -> impl Iterator<Item = SourceFileKey> + 'a {
        let dependents = st.dependents(file);
        steps
            .iter()
            .flat_map(move |&step| dependents[step as usize].iter().flat_map(move |set| set.iter_valid(st)))
    }

    /// The files that import the module-level name of `symbol`, or the `alias` an import gives it, from another file
    /// than its own: from a package that imports it (`from .models import Thing`, `from .thing import *`).
    fn importers_through(
        session: &SessionInfo,
        symbol: SymbolKey,
        file: SourceFileKey,
        alias: Option<&str>,
    ) -> Vec<SourceFileKey> {
        let st = session.st();
        // of the file, or the file itself (`from . import thing as other`)
        let of_file = match symbol.typ() {
            SymType::CLASS | SymType::FUNCTION | SymType::VARIABLE => st.parent(symbol) == Some(SymbolKey::from(file)),
            _ => symbol == SymbolKey::from(file),
        };
        if !of_file || st.is_external(file.into()) {
            return vec![];
        }
        let names: Vec<String> = std::iter::once(st.name(symbol).to_string())
            .chain(alias.map(String::from))
            .collect();
        let mut found = vec![];
        let mut seen = HashSet::from_iter([file]);
        let mut queue = vec![file];
        while let Some(exporter) = queue.pop() {
            let steps = [BuildSteps::ARCH, BuildSteps::ARCH_EVAL];
            let dependents: HashSet<SourceFileKey> = ReferenceFeature::dependents_at(st, exporter, &steps).collect();
            for dependent in dependents {
                if !matches!(
                    dependent,
                    SourceFileKey::File(_) | SourceFileKey::PythonPackage(_) | SourceFileKey::Module(_)
                ) || !seen.insert(dependent)
                {
                    continue;
                }
                if exporter != file
                    && session
                        .file_mgr()
                        .get_file_info(st.file_path(dependent))
                        .is_some_and(|info| {
                            session.file_mgr()[info].text_document().is_some_and(|document| {
                                names.iter().any(|name| document.contents().contains(name.as_str()))
                            })
                        })
                {
                    found.push(dependent);
                }
                let imports_it = names.iter().any(|name| {
                    st.get_content_symbol(dependent.into(), name, u32::MAX).symbols.iter()
                    .any(|symbol| matches!(symbol, SymbolKey::Variable(variable) if st[*variable].is_import_variable))
                });
                if imports_it {
                    queue.push(dependent);
                }
            }
        }
        found
    }

    /// The Python files that may use `symbol` (a function or a class) and spell `spelled`: those that depend on its
    /// file or on its model, and those of the modules that see a member of a model.
    pub(crate) fn python_files_using(
        session: &SessionInfo,
        symbol: SymbolKey,
        spelled: &str,
    ) -> HashSet<SourceFileKey> {
        let st = session.st();
        let mut files = HashSet::default();
        let Some(file) = st.get_file(symbol) else { return files };
        files.insert(file);
        let steps = [BuildSteps::ARCH, BuildSteps::ARCH_EVAL, BuildSteps::VALIDATION];
        files.extend(ReferenceFeature::dependents_at(st, file, &steps));
        files.extend(ReferenceFeature::importers_through(session, symbol, file, None));
        if let Some(SymbolKey::Class(class)) = st.get_in_parents(symbol, &[SymType::CLASS], true)
            && let Some(model) = st[class]._model.as_ref()
        {
            if let Some(model) = session.model_mgr().get_model(&model.name) {
                files.extend(model.dependents.iter_valid(st));
            }
            if let Some(declaring) = st.find_module(symbol) {
                let declaring = st[declaring].dir_name.clone();
                for module in ReferenceFeature::loaded_modules(session) {
                    if ModuleSymbol::is_in_deps(st, module, &declaring) {
                        files.extend(ReferenceFeature::python_files_of(session, module));
                    }
                }
            }
        }
        files.retain(|&file| {
            matches!(
                file,
                SourceFileKey::File(_) | SourceFileKey::PythonPackage(_) | SourceFileKey::Module(_)
            ) && session
                .file_mgr()
                .get_file_info(st.file_path(file))
                .is_some_and(|info| {
                    session.file_mgr()[info]
                        .text_document()
                        .is_some_and(|document| document.contents().contains(spelled))
                })
        });
        files
    }

    /// The data files that the code of the modules that see the module `seen` loads itself (`convert_file`), that spell
    /// `spelled` and are no data of a module: path, module and text.
    fn loaded_files(
        session: &SessionInfo,
        seen: &OYarn,
        spelled: &str,
    ) -> Vec<(String, ModuleKey, String)> {
        session
            .st()
            .dynamic_xml_ids
            .loaded_files()
            .into_iter()
            .filter_map(|(module, path)| {
                let module = session
                    .sync_odoo
                    .modules
                    .get(module.as_str())
                    .and_then(|module| module.upgrade(session.st()))?;
                if !ModuleSymbol::is_in_deps(session.st(), module, seen)
                    || session.st()[module].data_file_symbols().contains_key(path.as_str())
                {
                    return None;
                }
                let text = crate::core::dynamic_xml_ids::DynamicXmlIds::text_of_file(session, &path)?;
                text.contains(spelled).then_some((path, module, text))
            })
            .collect()
    }

    fn references_in_loaded_file(
        session: &mut SessionInfo,
        path: &str,
        module: ModuleKey,
        text: &str,
        target: &ReferenceTarget,
    ) -> Vec<Location> {
        let extension = Path::new(path)
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match extension.as_str() {
            "xml" => match roxmltree::Document::parse(text) {
                Ok(document) => {
                    XmlAstReferenceVisitor::search_file(session, path, Some(module), document.root_element(), target)
                }
                Err(_) => vec![],
            },
            "csv" => {
                let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(text.as_bytes());
                let model = Self::csv_model_of(path);
                CsvAstReferenceVisitor::search_file(
                    session,
                    path,
                    Some(module),
                    &mut reader,
                    model.as_ref(),
                    target,
                    text,
                )
            }
            _ => vec![],
        }
    }

    /// The Python files of `module`: its `__init__.py`, its packages and their files.
    fn python_files_of(session: &SessionInfo, module: ModuleKey) -> Vec<SourceFileKey> {
        let mut files = vec![SourceFileKey::Module(module)];
        let mut to_visit: Vec<SymbolKey> = vec![module.into()];
        while let Some(parent) = to_visit.pop() {
            for child in session.st().all_symbols(parent) {
                match child {
                    SymbolKey::File(file) => files.push(SourceFileKey::File(file)),
                    SymbolKey::PythonPackage(package) => {
                        files.push(SourceFileKey::PythonPackage(package));
                        to_visit.push(child);
                    }
                    _ => {}
                }
            }
        }
        files
    }

    fn get_manifest_ast(session: &mut SessionInfo, module: ModuleKey) -> Option<(String, Arc<IndexedModule>)> {
        let manifest_path = Path::new(&session.st()[module].path).join("__manifest__.py").sanitize();
        let file_info = session.file_mgr().get_file_info(&manifest_path)?;
        // may have been evicted from the AST cache
        if !session.file_mgr()[file_info].file_info_ast.ast.is_built() {
            FileInfo::prepare_ast(session, file_info);
        }
        session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned().map(|py_ast| (manifest_path, py_ast))
    }

    //the name inside the manifest will be different, so we only search for the key in this module and return the location with the range
    fn find_name_in_manifest(session: &mut SessionInfo, module: ModuleKey) -> Vec<Location> {
        let mut locations = Vec::new();
        let Some((manifest_path, py_ast)) = Self::get_manifest_ast(session, module) else {
            return locations;
        };
        let stmts = py_ast.get_stmts();
        if stmts.len() != 1 {
            return locations;
        }
        let Stmt::Expr(e) = &stmts[0] else {return locations;};
        let Expr::Dict(d) = &*e.value else {return locations;};
        for dict_item in d.items.iter() {
            let Some(key) = dict_item.key.as_ref() else {continue;};
            let value = &dict_item.value;
            let Expr::StringLiteral(key_s) = key else {continue;};
            let Expr::StringLiteral(value_s) = value else {continue;};
            if key_s.value.to_str() == "name" {
                let range = FileMgr::text_range_to_range(session, &manifest_path, value_s.range());
                locations.push(Location {
                    uri: FileMgr::pathname2uri(&manifest_path),
                    range,
                });
            }
        }
        locations
    }

    /// The strings of the manifest `stmts` that name a function of the module.
    pub(crate) fn hooks_of_manifest(stmts: &[Stmt]) -> Vec<&ruff_python_ast::ExprStringLiteral> {
        let [Stmt::Expr(expr)] = stmts else { return vec![] };
        let Expr::Dict(manifest) = expr.value.as_ref() else {
            return vec![];
        };
        manifest
            .items
            .iter()
            .filter_map(|item| match (item.key.as_ref(), &item.value) {
                (Some(Expr::StringLiteral(key)), Expr::StringLiteral(value))
                    if matches!(
                        key.value.to_str(),
                        "pre_init_hook" | "post_init_hook" | "uninstall_hook" | "post_load"
                    ) =>
                {
                    Some(value)
                }
                _ => None,
            })
            .collect()
    }

    /// What the import that binds `variable` gives, if that is known.
    pub(crate) fn imported_by(st: &SymbolTable, variable: VariableKey) -> Option<SymbolKey> {
        st[variable]
            .evaluations
            .iter()
            .find_map(|evaluation| evaluation.symbol.get_symbol_ptr().upgrade_weak(st))
    }

    /// The functions that the module gives as `name`, also those it imports.
    pub(crate) fn functions_of_module(session: &SessionInfo, module: ModuleKey, name: &str) -> Vec<SymbolKey> {
        let st = session.st();
        let mut found = vec![];
        for mut symbol in st.get_content_symbol(module.into(), name, u32::MAX).symbols {
            for _ in 0..32 {
                match symbol {
                    SymbolKey::Variable(variable) if st[variable].is_import_variable => {
                        match ReferenceFeature::imported_by(st, variable) {
                            Some(imported) => symbol = imported,
                            None => break,
                        }
                    }
                    _ => break,
                }
            }
            if matches!(symbol, SymbolKey::Function(_)) && !found.contains(&symbol) {
                found.push(symbol);
            }
        }
        found
    }

    /// Where the manifests name the function `symbol` (`'post_init_hook': 'post_init'`), that a module gives as `name`.
    fn find_hook_in_manifests(session: &mut SessionInfo, symbol: SymbolKey, name: &str) -> Vec<Location> {
        let mut locations = vec![];
        for module in ReferenceFeature::loaded_modules(session) {
            if !ReferenceFeature::functions_of_module(session, module, name).contains(&symbol) {
                continue;
            }
            let Some((manifest_path, py_ast)) = Self::get_manifest_ast(session, module) else {
                continue;
            };
            for hook in Self::hooks_of_manifest(py_ast.get_stmts()) {
                if hook.value.to_str() == name
                    && let Some(range) = AstUtils::range_in_file(hook, 0, name.len())
                {
                    let range = FileMgr::text_range_to_range(session, &manifest_path, range);
                    locations.push(Location {
                        uri: FileMgr::pathname2uri(&manifest_path),
                        range,
                    });
                }
            }
        }
        locations
    }

    fn find_depend_in_manifest(session: &mut SessionInfo, module: ModuleKey, module_name: &str) -> Vec<Location> {
        let mut locations = Vec::new();
        let Some((manifest_path, py_ast)) = Self::get_manifest_ast(session, module) else {
            return locations;
        };
        let stmts = py_ast.get_stmts();
        if stmts.len() != 1 {
            return locations;
        }
        let Stmt::Expr(e) = &stmts[0] else {return locations;};
        let Expr::Dict(d) = &*e.value else {return locations;};
        for dict_item in d.items.iter() {
            let Some(key) = dict_item.key.as_ref() else {continue;};
            let value = &dict_item.value;
            let Expr::StringLiteral(key_s) = key else {continue;};
            let Expr::List(depends_d) = value else {continue;};
            if key_s.value.to_str() == "depends" {
                for value in depends_d.elts.iter() {
                    let Expr::StringLiteral(value_s) = value else {continue;};
                    if value_s.value.to_str() == module_name {
                        let range = FileMgr::text_range_to_range(session, &manifest_path, value_s.range());
                        locations.push(Location {
                            uri: FileMgr::pathname2uri(&manifest_path),
                            range,
                        });
                    }
                }
            }
        }
        locations
    }
}

/// The strings of a file, by their start, those that stand where a model is named, and those where another thing is (an
/// XML id, the code of a sequence).
#[derive(Default)]
struct ModelNames {
    strings: HashSet<TextSize>,
    named: HashSet<TextSize>,
    others: HashSet<TextSize>,
}

impl ModelNames {
    fn name(&mut self, expr: &Expr) {
        match expr {
            Expr::StringLiteral(string) => {
                self.named.insert(string.range.start());
            }
            Expr::List(list) => list.elts.iter().for_each(|elt| self.name(elt)),
            Expr::Tuple(tuple) => tuple.elts.iter().for_each(|elt| self.name(elt)),
            Expr::Dict(dict) => dict
                .items
                .iter()
                .filter_map(|item| item.key.as_ref())
                .for_each(|key| self.name(key)),
            Expr::If(ternary) => {
                self.name(&ternary.body);
                self.name(&ternary.orelse);
            }
            Expr::BoolOp(operation) => operation.values.iter().for_each(|value| self.name(value)),
            Expr::Named(named) => self.name(&named.value),
            _ => {}
        }
    }

    /// Whether `key` is a key of a dict the value of which names a model.
    fn is_model_key(key: &Expr) -> bool {
        matches!(key, Expr::StringLiteral(key) if matches!(
            key.value.to_str(),
            "model" | "res_model" | "active_model" | "relation" | "default_res_model" | "default_model"
        ))
    }

    /// Whether `mode` is an operation that `ir.model.access` checks.
    fn is_access_mode(mode: &Expr) -> bool {
        matches!(mode, Expr::StringLiteral(mode)
            if matches!(mode.value.to_str(), "read" | "write" | "create" | "unlink"))
    }

    /// Whether `expr` holds the models by their names: an environment or a registry.
    fn is_models(expr: &Expr) -> bool {
        let name = match expr {
            Expr::Call(call) => AstUtils::callee_name(call),
            other => AstUtils::last_name(other).unwrap_or_default(),
        };
        matches!(name, "env" | "pool" | "registry" | "Environment" | "Registry")
    }
}

impl<'a> ruff_python_ast::visitor::Visitor<'a> for ModelNames {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        let assigned = match stmt {
            Stmt::Assign(assign) => assign.targets.first().map(|target| (target, assign.value.as_ref())),
            Stmt::AnnAssign(assign) => assign.value.as_deref().map(|value| (assign.target.as_ref(), value)),
            _ => None,
        };
        if let Some((Expr::Name(target), value)) = assigned
            && matches!(target.id.as_str(), "_name" | "_inherit" | "_inherits" | "_depends")
        {
            self.name(value);
        }
        ruff_python_ast::visitor::walk_stmt(self, stmt);
    }

    fn visit_annotation(&mut self, expr: &'a Expr) {
        self.name(expr);
        ruff_python_ast::visitor::walk_expr(self, expr);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::StringLiteral(string) => {
                self.strings.insert(string.range.start());
            }
            // `env['note']`
            Expr::Subscript(subscript) if Self::is_models(&subscript.value) => self.name(&subscript.slice),
            // `'note' in self.env`, `record._name == 'note'`
            Expr::Compare(compare)
                if compare
                    .operands
                    .iter()
                    .any(|value| Self::is_models(value) || AstUtils::last_name(value) == Some("_name")) =>
            {
                compare.operands.iter().for_each(|value| self.name(value));
            }
            Expr::Dict(dict) => {
                for item in dict.items.iter() {
                    if item.key.as_ref().is_some_and(Self::is_model_key) {
                        self.name(&item.value);
                    }
                    if let (Some(Expr::StringLiteral(key)), Expr::StringLiteral(value)) =
                        (item.key.as_ref(), &item.value)
                        && matches!(key.value.to_str(), "code" | "template")
                    {
                        self.others.insert(value.range.start());
                    }
                }
            }
            Expr::Tuple(leaf)
                if let [
                    Expr::StringLiteral(field),
                    Expr::StringLiteral(_),
                    Expr::StringLiteral(value),
                ] = leaf.elts.as_slice()
                    && field.value.to_str() == "code" =>
            {
                self.others.insert(value.range.start());
            }
            // `('res_model', '=', 'note')`
            Expr::Tuple(leaf)
                if let [Expr::StringLiteral(field), Expr::StringLiteral(_), value] = leaf.elts.as_slice()
                    && matches!(field.value.to_str(), "model" | "res_model" | "model_name" | "relation") =>
            {
                self.name(value)
            }
            Expr::Call(call) => {
                let callee = AstUtils::callee_name(call);
                if AstUtils::names_no_model(callee)
                    && let Some(Expr::StringLiteral(other)) = call.arguments.args.first()
                {
                    self.others.insert(other.range.start());
                }
                // `env.get('note')`, `env['ir.model']._get('note')`
                if let Expr::Attribute(attribute) = call.func.as_ref()
                    && (callee == "get" && Self::is_models(&attribute.value)
                        || matches!(callee, "_get" | "_get_id")
                        || callee == "check" && call.arguments.args.get(1).is_some_and(Self::is_access_mode))
                    && let Some(model) = call.arguments.args.first()
                {
                    self.name(model);
                }
                if matches!(callee, "Many2one" | "One2many" | "Many2many")
                    && let Some(comodel) = call.arguments.args.first()
                {
                    self.name(comodel);
                }
                // `fields.Reference([('note', "Note")])`
                let selection = |expr: &'a Expr| -> Vec<&'a Expr> {
                    match expr {
                        Expr::List(list) => list
                            .elts
                            .iter()
                            .filter_map(|item| match item {
                                Expr::Tuple(tuple) => tuple.elts.first(),
                                _ => None,
                            })
                            .collect(),
                        _ => vec![],
                    }
                };
                if callee == "Reference"
                    && let Some(models) = call.arguments.args.first()
                {
                    selection(models).into_iter().for_each(|model| self.name(model));
                }
                for keyword in call.arguments.keywords.iter() {
                    match keyword.arg.as_ref().map(|arg| arg.as_str()) {
                        Some(
                            "comodel_name" | "model" | "res_model" | "active_model" | "relation" | "default_res_model"
                            | "default_model",
                        ) => self.name(&keyword.value),
                        Some("selection") if callee == "Reference" => {
                            selection(&keyword.value).into_iter().for_each(|model| self.name(model))
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        ruff_python_ast::visitor::walk_expr(self, expr);
    }
}

/// The scope of PEP 695 type parameters: where their names are evaluated (the `def` or the `class`, the scope of a
/// `type` statement), the end of what declares them, their names.
type TypeParamScope = (SymbolKey, TextSize, Vec<String>);

struct ReferenceVisitor {
    sym_stack: Vec<SymbolKey>,
    /// The names searched and the text of the file, to pass over the statements that spell none of them.
    spelled: Option<(Vec<String>, String)>,
}

impl ReferenceVisitor {

    pub fn browse_file(&mut self, session: &mut SessionInfo, file_symbol: SourceFileKey, stmts: &[Stmt]) {
        self.sym_stack.push(file_symbol.into());
        self.visit_vec_stmt(session, stmts);
    }

    pub fn visit_vec_stmt(&mut self, session: &mut SessionInfo, vec_ast: &[Stmt]) {
        for stmt in vec_ast.iter() {
            if let Some((names, text)) = self.spelled.as_ref()
                && let Some(code) = text.get(stmt.start().to_usize()..stmt.end().to_usize())
                && !names.iter().any(|name| code.contains(name.as_str()))
            {
                continue;
            }
            match stmt {
                Stmt::FunctionDef(f) => {
                    self.visit_func_def(session, f);
                },
                Stmt::ClassDef(c) => {
                    self.visit_class_def(session, c);
                },
                Stmt::Try(t) => {
                    self.visit_try(session, t);
                },
                Stmt::Import(i) => {
                    self._resolve_import(session, None, &i.names, None, &i.range);
                },
                Stmt::ImportFrom(i) => {
                    self._resolve_import(session, i.module.as_ref(), &i.names, Some(i.level), &i.range);
                },
                Stmt::Assign(a) => {
                    self.visit_assign(session, a);
                },
                Stmt::AnnAssign(a) => {
                    self.visit_ann_assign(session, a);
                },
                Stmt::Expr(e) => {
                    self.visit_expr(session, &e.value, &e.value.start());
                },
                Stmt::If(i) => {
                    self.visit_if(session, i);
                },
                Stmt::Break(_) => {},
                Stmt::Continue(_) => {},
                Stmt::Delete(d) => {
                    for target in d.targets.iter() {
                        self.visit_expr(session, target, &target.start());
                    }
                },
                Stmt::For(f) => {
                    self.visit_expr(session, &f.iter, &f.iter.start());
                    self.visit_expr(session, &f.target, &f.target.start());
                    self.visit_vec_stmt(session, &f.body);
                    self.visit_vec_stmt(session, &f.orelse);
                },
                Stmt::While(w) => {
                    self.visit_expr(session, &w.test, &w.test.start());
                    self.visit_vec_stmt(session, &w.body);
                    self.visit_vec_stmt(session, &w.orelse);
                },
                Stmt::Return(stmt_return) => self.visit_return_stmt(session, stmt_return),
                Stmt::AugAssign(stmt_aug_assign) => self.visit_aug_assign(session, stmt_aug_assign),
                Stmt::TypeAlias(stmt_type_alias) => self.visit_type_alias(session, stmt_type_alias),
                Stmt::With(stmt_with) => self.visit_with(session, stmt_with),
                Stmt::Match(stmt_match) => self.visit_match(session, stmt_match),
                Stmt::Raise(stmt_raise) => self.visit_raise(session, stmt_raise),
                Stmt::Assert(stmt_assert) => self.visit_assert(session, stmt_assert),
                Stmt::Global(_) => {},
                Stmt::Nonlocal(_) => {},
                Stmt::Pass(_) => {},
                Stmt::IpyEscapeCommand(_) => {},
            }
        };
    }

    fn _resolve_import(&mut self, session: &mut SessionInfo, _from_stmt: Option<&Identifier>, name_aliases: &[Alias], _level: Option<u32>, _range: &TextRange) {
        let file_symbol = session.st().get_file(self.sym_stack[0]);
        let file_symbol = file_symbol.expect("file symbol not found");
        let Some(eval_search) = session.sync_odoo.evaluation_search.clone() else {
            return;
        };
        let all_models = matches!(eval_search, ReferenceTarget::Models);
        let named = match &eval_search {
            ReferenceTarget::Named(name) => Some(name.clone()),
            _ => None,
        };
        let eval_search_syms = match eval_search {
            ReferenceTarget::Symbols(symbols) => symbols,
            ReferenceTarget::Models | ReferenceTarget::Named(_) => HashSet::default(),
            ReferenceTarget::String(_) => return,
        };
        for alias in name_aliases.iter() {
            if alias.name.id == "*" {
                continue;
            }
            let var_name = match alias.asname.as_ref() {
                Some(asname) => asname.id.as_str(),
                None => alias.name.id.split(".").next().unwrap(),
            };
            let variable = session.st().get_positioned_symbol(*self.sym_stack.last().unwrap(), var_name, &alias.range);
            let Some(SymbolKey::Variable(variable_key)) = variable else { continue };
            for evaluation in session.st()[variable_key].evaluations.clone() {
                let eval_sym = evaluation.symbol.get_symbol(session, None, &mut vec![], Some(file_symbol.into()));
                if !matches!(eval_sym, EvaluationSymbolPtr::WEAK(_)) {
                    continue;
                }
                if all_models {
                    let ends: Vec<SymbolKey> = SymbolTable::follow_imported_ref(&eval_sym, session, None).iter()
                        .filter_map(|end_sym| end_sym.upgrade_weak(session.st()))
                        .filter(|symbol| matches!(symbol, SymbolKey::Class(class) if session.st()[*class]._model.is_some()))
                        .collect();
                    let path = session.st().file_path(file_symbol).to_string();
                    for end in ends {
                        let range = FileMgr::text_range_to_range(session, &path, alias.range);
                        session.sync_odoo.evaluation_index.push(ReferenceIndexHit {
                            key: ReferenceIndexKey::Class(end), range, anchor: None, unless: None, foreign: None,
                        });
                    }
                    continue;
                }
                if let Some(name) = named.as_ref() {
                    let mut ends: Vec<SymbolKey> = vec![];
                    for end in SymbolTable::follow_imported_ref(&eval_sym, session, None).iter().filter_map(|end_sym| end_sym.upgrade_weak(session.st())) {
                        if session.st().try_name(end) == Some(name) && !ends.contains(&end) {
                            ends.push(end);
                        }
                    }
                    if !ends.is_empty() {
                        let path = session.st().file_path(file_symbol).to_string();
                        let range = FileMgr::text_range_to_range(session, &path, alias.range);
                        session.sync_odoo.evaluation_members.push(MemberHit { symbols: ends.into(), range, anchor: None, foreign: None });
                    }
                    continue;
                }
                if SymbolTable::follow_imported_ref(&eval_sym, session, None).iter().any(|end_sym|
                    end_sym.upgrade_weak(session.st()).is_some_and(|symbol| eval_search_syms.contains(&symbol))) {
                        let path = session.st().file_path(file_symbol).to_string();
                        let range = FileMgr::text_range_to_range(session, &path, alias.range);
                        session.sync_odoo.evaluation_locations.push((Location {
                            uri: FileMgr::pathname2uri(&path),
                            range,
                        }, None));
                    }
            }
        }
    }

    fn visit_decorators(&mut self, session: &mut SessionInfo, decorators: &[Decorator]) {
        for decorator in decorators.iter() {
            self.visit_expr(session, &decorator.expression, &decorator.range.start());
        }
    }

    /// Defaults and annotations are evaluated where the `def` is, not inside it; the annotations see its
    /// PEP 695 type parameters (`def f[T](x: T)`), in `annotations`.
    fn visit_parameters(
        &mut self,
        session: &mut SessionInfo,
        parameters: &Parameters,
        max_infer: &TextSize,
        annotations: Option<&TypeParamScope>,
    ) {
        for parameter in parameters.iter() {
            if let Some(annotation) = parameter.annotation() {
                self.visit_annotation(session, annotation, max_infer, annotations);
            }
            if let Some(default) = parameter.default() {
                self.visit_expr(session, default, max_infer);
            }
        }
    }

    /// An annotation or a base: where the `def` or `class` is, but a name of its type parameters in their scope.
    fn visit_annotation(
        &mut self,
        session: &mut SessionInfo,
        expr: &Expr,
        max_infer: &TextSize,
        annotations: Option<&TypeParamScope>,
    ) {
        /// The names and attributes of names of an expression (`a.b` of `a.b[c]`, and `c`), and its strings (forward
        /// references, `dict["Model", T]`).
        struct Chains<'a>(Vec<&'a Expr>);
        impl<'a> Visitor<'a> for Chains<'a> {
            fn visit_expr(&mut self, expr: &'a Expr) {
                match expr {
                    Expr::Name(_) | Expr::StringLiteral(_) => self.0.push(expr),
                    Expr::Attribute(attribute)
                        if AstUtils::root_name(&ExprOrIdent::Expr(&attribute.value)).is_some()
                            && !matches!(attribute.value.as_ref(), Expr::Subscript(_)) =>
                    {
                        self.0.push(expr)
                    }
                    Expr::Subscript(subscript) => ReferenceVisitor::walk_typing_subscript(self, subscript),
                    _ => walk_expr(self, expr),
                }
            }
        }
        let Some((scope, end, names)) = annotations else {
            self.visit_expr(session, expr, max_infer);
            return self.visit_forward_references(session, expr);
        };
        let mut chains = Chains(vec![]);
        chains.visit_expr(expr);
        let mut chains: Vec<Expr> = chains.0.into_iter().cloned().collect();
        // a forward reference is read as the expression it holds, at its place in the file
        if chains.iter().any(|chain| chain.is_string_literal_expr())
            && let Some(text) = self.file_text(session)
        {
            for _ in 0..4 {
                let (strings, others): (Vec<Expr>, Vec<Expr>) =
                    chains.into_iter().partition(|chain| chain.is_string_literal_expr());
                chains = others;
                if strings.is_empty() {
                    break;
                }
                for string in strings {
                    let parsed = match string.as_string_literal_expr().map(|literal| literal.value.as_slice()) {
                        Some([literal]) => ruff_python_parser::parse_string_annotation(&text, literal).ok(),
                        _ => None,
                    };
                    match parsed {
                        Some(parsed) => {
                            let parsed = parsed.into_expr();
                            let mut inner = Chains(vec![]);
                            inner.visit_expr(&parsed);
                            chains.extend(inner.0.into_iter().cloned());
                        }
                        None => chains.push(string),
                    }
                }
            }
        }
        let in_scope = |chain: &Expr| {
            AstUtils::root_name(&ExprOrIdent::Expr(chain)).is_some_and(|root| names.iter().any(|name| name == root))
        };
        if !chains.iter().any(in_scope) {
            self.visit_expr(session, expr, max_infer);
            return self.visit_forward_references(session, expr);
        }
        for chain in chains.iter() {
            match in_scope(chain) {
                true => {
                    Evaluation::eval_from_ast(session, chain, *scope, end, false, &mut vec![]);
                }
                false => self.visit_expr(session, chain, max_infer),
            }
        }
    }

    /// The strings of an annotation (`x: "b.Thing | None"`): read late, as the names of the whole scope, also in a file
    /// that does not spell the name searched (`b.Alias` of `Thing`).
    fn visit_forward_references(&mut self, session: &mut SessionInfo, expr: &Expr) {
        struct Strings<'a>(Vec<&'a ruff_python_ast::StringLiteral>);
        impl<'a> Visitor<'a> for Strings<'a> {
            fn visit_expr(&mut self, expr: &'a Expr) {
                match expr {
                    Expr::StringLiteral(string) => {
                        if let [literal] = string.value.as_slice() {
                            self.0.push(literal);
                        }
                    }
                    Expr::Subscript(subscript) => ReferenceVisitor::walk_typing_subscript(self, subscript),
                    _ => walk_expr(self, expr),
                }
            }
        }
        let mut strings = Strings(vec![]);
        strings.visit_expr(expr);
        if strings.0.is_empty() {
            return;
        }
        let Some(text) = self.file_text(session) else { return };
        let scope = *self.sym_stack.last().unwrap();
        for literal in strings.0 {
            if let Ok(parsed) = ruff_python_parser::parse_string_annotation(&text, literal) {
                Evaluation::eval_from_ast(
                    session,
                    &parsed.into_expr(),
                    scope,
                    &TextSize::new(u32::MAX),
                    false,
                    &mut vec![],
                );
            }
        }
    }

    /// Walks a subscript of an annotation: the strings of `Literal[...]` and the metadata of `Annotated[...]` are
    /// values, not forward references (as `python_scopes` reads them).
    fn walk_typing_subscript<'a, V: Visitor<'a>>(visitor: &mut V, subscript: &'a ruff_python_ast::ExprSubscript) {
        let name = AstUtils::last_name(&subscript.value).unwrap_or_default();
        visitor.visit_expr(&subscript.value);
        match (name, subscript.slice.as_ref()) {
            ("Literal", _) => {}
            ("Annotated", Expr::Tuple(tuple)) => {
                if let Some(annotation) = tuple.elts.first() {
                    visitor.visit_expr(annotation);
                }
            }
            (_, slice) => visitor.visit_expr(slice),
        }
    }

    /// The text of the file browsed.
    fn file_text(&self, session: &SessionInfo) -> Option<String> {
        let file = self.sym_stack.first().copied()?;
        let path = session.st().paths(file).into_iter().next()?;
        let info = session.file_mgr().get_file_info(&path)?;
        session.file_mgr()[info]
            .text_document()
            .map(|text| text.contents().to_string())
    }

    /// The scope of the PEP 695 type parameters of `symbol`, if any, and their bounds visited.
    fn visit_type_params(
        &mut self,
        session: &mut SessionInfo,
        symbol: Option<SymbolKey>,
        type_params: Option<&TypeParams>,
        max_infer: &TextSize,
    ) -> Option<TypeParamScope> {
        let type_params = type_params?;
        let symbol = symbol?;
        Some(self.type_param_scope(session, (symbol, type_params.range.end()), type_params, max_infer))
    }

    /// The scope of `type_params`, evaluated in `at.0` up to `at.1`, and their bounds and defaults visited.
    fn type_param_scope(
        &mut self,
        session: &mut SessionInfo,
        at: (SymbolKey, TextSize),
        type_params: &TypeParams,
        max_infer: &TextSize,
    ) -> TypeParamScope {
        let names = AstUtils::type_param_names(type_params)
            .into_iter()
            .map(str::to_string)
            .collect();
        let scope = (at.0, at.1, names);
        for type_param in type_params.type_params.iter() {
            let exprs = match type_param {
                TypeParam::TypeVar(t) => [t.bound.as_deref(), t.default.as_deref()],
                TypeParam::ParamSpec(t) => [None, t.default.as_deref()],
                TypeParam::TypeVarTuple(t) => [None, t.default.as_deref()],
            };
            for expr in exprs.into_iter().flatten() {
                self.visit_annotation(session, expr, max_infer, Some(&scope));
            }
        }
        scope
    }

    fn visit_func_def(&mut self, session: &mut SessionInfo, f: &StmtFunctionDef) {
        self.visit_decorators(session, &f.decorator_list);
        let sym = session
            .st()
            .get_positioned_symbol(*self.sym_stack.last().unwrap(), &f.name, &f.range);
        let annotations = self.visit_type_params(session, sym, f.type_params.as_deref(), &f.range.start());
        self.visit_parameters(session, &f.parameters, &f.range.start(), annotations.as_ref());
        if let Some(returns) = f.returns.as_ref() {
            self.visit_annotation(session, returns, &f.range.start(), annotations.as_ref());
        }
        if let Some(sym) = sym {
            self.sym_stack.push(sym);
            self.visit_vec_stmt(session, &f.body);
            self.sym_stack.pop();
        }
    }

    fn visit_class_def(&mut self, session: &mut SessionInfo, c: &StmtClassDef) {
        self.visit_decorators(session, &c.decorator_list);
        let sym = session
            .st()
            .get_positioned_symbol(*self.sym_stack.last().unwrap(), &c.name, &c.range);
        let bases = self.visit_type_params(session, sym, c.type_params.as_deref(), &c.range.start());
        if let Some(arguments) = c.arguments.as_ref() {
            for base in arguments.args.iter() {
                self.visit_annotation(session, base, &c.range.start(), bases.as_ref());
            }
            for keyword in arguments.keywords.iter() {
                self.visit_annotation(session, &keyword.value, &c.range.start(), bases.as_ref());
            }
        }
        if let Some(sym) = sym {
            self.sym_stack.push(sym);
            self.visit_vec_stmt(session, &c.body);
            self.sym_stack.pop();
        }
    }

    fn visit_expr(&mut self, session: &mut SessionInfo, expr: &Expr, max_infer: &TextSize) {
        Evaluation::eval_from_ast(session, expr, *self.sym_stack.last().unwrap(), max_infer, false, &mut vec![]);
        // the types written as strings in `cast('T', x)`, `TypeVar('T', bound='B')`, `NewType('N', 'A')`
        struct Types<'a>(Vec<&'a Expr>);
        impl<'a> Visitor<'a> for Types<'a> {
            fn visit_expr(&mut self, expr: &'a Expr) {
                if let Expr::Call(call) = expr {
                    match AstUtils::callee_name(call) {
                        "cast" => self.0.extend(call.arguments.args.first()),
                        "TypeVar" | "NewType" => {
                            self.0.extend(call.arguments.args.iter().skip(1));
                            self.0.extend(
                                call.arguments
                                    .keywords
                                    .iter()
                                    .filter(|keyword| {
                                        keyword
                                            .arg
                                            .as_ref()
                                            .is_some_and(|arg| matches!(arg.as_str(), "bound" | "default" | "tp"))
                                    })
                                    .map(|keyword| &keyword.value),
                            );
                        }
                        _ => {}
                    }
                }
                walk_expr(self, expr);
            }
        }
        let mut types = Types(vec![]);
        types.visit_expr(expr);
        for type_expr in types.0 {
            self.visit_forward_references(session, type_expr);
        }
    }

    fn visit_assert(&mut self, session: &mut SessionInfo, stmt_assert: &StmtAssert) {
        self.visit_expr(session, &stmt_assert.test, &stmt_assert.range.start());
        if let Some(msg) = stmt_assert.msg.as_ref() {
            self.visit_expr(session, msg, &stmt_assert.range.start());
        }
    }

    fn visit_raise(&mut self, session: &mut SessionInfo, stmt_raise: &StmtRaise) {
        if let Some(exc) = stmt_raise.exc.as_ref() {
            self.visit_expr(session, exc, &stmt_raise.range.start());
        }
        if let Some(cause) = stmt_raise.cause.as_ref() {
            self.visit_expr(session, cause, &stmt_raise.range.start());
        }
    }

    fn visit_match(&mut self, session: &mut SessionInfo, stmt_match: &StmtMatch) {
        self.visit_expr(session, &stmt_match.subject, &stmt_match.range.start());
        for case in stmt_match.cases.iter() {
            self.visit_pattern(session, &case.pattern);
            if let Some(guard) = case.guard.as_ref() {
                self.visit_expr(session, guard, &case.pattern.start());
            }
            self.visit_vec_stmt(session, &case.body);
        }
    }

    /// A pattern can name types and constants, e.g. `case Point(x=0)` or `case Color.RED`.
    fn visit_pattern(&mut self, session: &mut SessionInfo, pattern: &Pattern) {
        let max_infer = pattern.range().start();
        match pattern {
            Pattern::MatchValue(value) => self.visit_expr(session, &value.value, &max_infer),
            Pattern::MatchClass(class) => {
                self.visit_expr(session, &class.cls, &max_infer);
                for pattern in class.arguments.patterns.iter() {
                    self.visit_pattern(session, pattern);
                }
                for keyword in class.arguments.keywords.iter() {
                    self.visit_pattern(session, &keyword.pattern);
                }
            },
            Pattern::MatchMapping(mapping) => {
                for key in mapping.keys.iter() {
                    self.visit_expr(session, key, &max_infer);
                }
                for pattern in mapping.patterns.iter() {
                    self.visit_pattern(session, pattern);
                }
            },
            Pattern::MatchSequence(sequence) => {
                for pattern in sequence.patterns.iter() {
                    self.visit_pattern(session, pattern);
                }
            },
            Pattern::MatchOr(or) => {
                for pattern in or.patterns.iter() {
                    self.visit_pattern(session, pattern);
                }
            },
            Pattern::MatchAs(as_pattern) => {
                if let Some(pattern) = as_pattern.pattern.as_ref() {
                    self.visit_pattern(session, pattern);
                }
            },
            Pattern::MatchStar(_) | Pattern::MatchSingleton(_) => {},
        }
    }

    fn visit_type_alias(&mut self, session: &mut SessionInfo, stmt_type_alias: &StmtTypeAlias) {
        // its value is evaluated when it is used: it sees the names of the whole scope, its own too, and its type
        // parameters, names of the statement only
        let late = TextSize::new(u32::MAX);
        let Some(type_params) = stmt_type_alias.type_params.as_deref() else {
            return self.visit_annotation(session, &stmt_type_alias.value, &late, None);
        };
        let at = (*self.sym_stack.last().unwrap(), stmt_type_alias.range.end());
        let scope = self.type_param_scope(session, at, type_params, &late);
        self.visit_annotation(session, &stmt_type_alias.value, &late, Some(&scope));
    }

    fn visit_aug_assign(&mut self, session: &mut SessionInfo, assign: &StmtAugAssign) {
        self.visit_expr(session, &assign.target, &assign.range.start());
        self.visit_expr(session, &assign.value, &assign.range.start());
    }

    fn visit_return_stmt(&mut self, session: &mut SessionInfo, stmt_return: &StmtReturn) {
        if let Some(value) = stmt_return.value.as_ref() {
            self.visit_expr(session, value, &stmt_return.range.start());
        }
    }

    fn visit_if(&mut self, session: &mut SessionInfo, node: &StmtIf) {
        self.visit_expr(session, &node.test, &node.test.start());
        self.visit_vec_stmt(session, &node.body);
        for elses in node.elif_else_clauses.iter() {
            if let  Some(test) = &elses.test {
                self.visit_expr(session, test, &test.start());
            }
            self.visit_vec_stmt(session, &elses.body);
        }
    }

    fn visit_with(&mut self, session: &mut SessionInfo, stmt_with: &StmtWith) {
        for item in stmt_with.items.iter() {
            self.visit_expr(session, &item.context_expr, &stmt_with.range.start());
            if let Some(optional_vars) = item.optional_vars.as_ref() {
                self.visit_expr(session, optional_vars, &stmt_with.range.start());
            }
        }
        self.visit_vec_stmt(session, &stmt_with.body);
    }

    fn visit_assign(&mut self, session: &mut SessionInfo, assign: &StmtAssign) {
        for assign_target in assign.targets.iter() {
            self.visit_expr(session, assign_target, &assign.range.start());
        }
        self.visit_expr(session, &assign.value, &assign.range.start());
    }

    fn visit_ann_assign(&mut self, session: &mut SessionInfo, assign: &StmtAnnAssign) {
        self.visit_expr(session, &assign.target, &assign.range.start());
        self.visit_expr(session, &assign.annotation, &assign.range.start());
        self.visit_forward_references(session, &assign.annotation);
        if let Some(value) = assign.value.as_ref() {
            self.visit_expr(session, value, &assign.range.start());
        }
    }

    fn visit_try(&mut self, session: &mut SessionInfo, node: &StmtTry) {
        self.visit_vec_stmt(session, &node.body);
        for handler in node.handlers.iter() {
            let ExceptHandler::ExceptHandler(handler) = handler;
            if let Some(type_) = handler.type_.as_ref() {
                self.visit_expr(session, type_, &handler.range.start());
            }
            self.visit_vec_stmt(session, &handler.body);
        }
        self.visit_vec_stmt(session, &node.orelse);
        self.visit_vec_stmt(session, &node.finalbody);
    }
}
