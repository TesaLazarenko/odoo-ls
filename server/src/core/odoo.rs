use crate::constants::OYarn;
use crate::core::build_scheduler::BuildScheduler;
use crate::core::component_mgr::ComponentMgr;
use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::entry_point::{EntryPointKey, EntryPointType};
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::file_mgr::{AstKind, FileInfo, PreloadedFile};
use crate::core::js_declarations;
use crate::core::js_module_scope;
use crate::core::dynamic_xml_ids::DynamicXmlIds;
use crate::core::js_lint::JsLint;
use crate::core::module_load_order::{drop_loaded_dependencies, sort_by_load_order};
use crate::core::pre_parser::{PreParseCache, PreParser};
use crate::core::runtime_fields::RuntimeFields;
use crate::core::symbols::{ClassSymbol, ModuleSymbol};
use crate::core::symbols::storage::{FileSystemSymbolParent, JsFileParent, SymbolTable};
use crate::core::symbols::storage::metrics::{log_slotmap_capacities, log_symbol_counts, log_memory_usage};
use crate::core::symbols::symbol_keys::{BuildableSymbolKey, KeyValidator, ClassKey, FileSystemSymbolKey, FunctionKey, ModuleKey, NamespaceKey, SourceFileKey, SymbolKey, Wk, XmlId, XmlTemplateKey};
use crate::core::symbols::symbol_table_impl::{CreateError, MemberCache};
use crate::core::tsserver_bridge::{TsDiagnostic, TsServerBridge};
use crate::core::tsserver_paths::generate_paths_map;
use crate::features::tsserver_completion::TsCompletionResolveData;
use crate::features::owl_virtual;
use crate::lsp_types_custom::{ConfigDiagnosticAction, ConfigDiagnosticMessage, ConfigDiagnosticMessageLevel};
use crate::odoo_version::OdooVersion;
use crate::features::document_symbols::DocumentSymbolFeature;
use crate::features::references::{ReferenceFeature, ReferenceTarget};
use crate::features::workspace_symbols::WorkspaceSymbolFeature;
use crate::features::declaration::DeclarationFeature;
use crate::features::completion::CompletionFeature;
use crate::features::completion_xml::XmlCompletionFeature;
use crate::features::definition::DefinitionFeature;
use crate::features::hover::HoverFeature;
use crate::progress_reporter::ProgressReporterPercentage;
use crate::threads::{send_notification_via, SessionInfo, ThreadMessage, TsServerDiagnostics};
use crate::features::semantic_tokens::SemanticTokensFeature;
use crate::weak_collections::{WeakMap, WeakSet};
use crate::utils::{HashMap, is_dir_cs, is_file_cs, range_to_text_range};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use lsp_server::{ErrorCode, RequestId, ResponseError};
use lsp_types::request::GotoDeclarationResponse;
use lsp_types::*;
use request::{RegisterCapability, Request, WorkspaceConfiguration};
use ruff_source_file::PositionEncoding;
use ruff_text_size::TextRange;
use tracing::{error, warn, info};

use crate::utils::HashSet;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::env;
use regex::Regex;
use crate::{constants::*, Sy};
use crate::tree::{Tree, TreeStrSlice};
use super::config::{self, DEFAULT_PROFILE_NAME, get_configuration, ConfigEntry, ConfigView};
use super::entry_point::{EntryPoint, EntryPointMgr};
use super::file_mgr::FileMgr;
use super::import_resolver::ImportCache;
use crate::core::model::{Model, ModelKey, ModelMgr, ModelReader};
use crate::core::python_arch_builder::PythonArchBuilder;
use crate::utils::{PathSanitizer, ToFilePath as _, expand_language_code};
use crate::S;
//use super::python_arch_builder::PythonArchBuilder;

/// `load_index_modules` pre-parses the files ahead of the build from this number of modules.
const PRE_PARSE_MIN_MODULES: usize = 4;

static VERSION_REGEX: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
    Regex::new(r#"version_info = \((['\"]?(\D+~)?\d+['\"]?, \d+, \d+, \w+, \d+, \D+)\)"#).unwrap()
});

/// What a long request does at one of its safe points ([`SyncOdoo::yield_point`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Yield {
    Continue,
    /// The request stops: it returns as when it is cancelled, what it built stays.
    Abort,
}

/// The request that runs with safe points: in the loading of modules, in its rebuild without
/// validation and in the visit of the files (Find References).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestYield {
    /// `textDocument/references`: stops when cancelled, or when a notification that changes the
    /// text of the documents (open, change, close) waits behind it (`ContentModified`); answers
    /// the read-only requests that wait in front of the others.
    References,
    /// Rename, call hierarchy: stop when cancelled.
    CancelOnly,
}

/// Why the request stopped at a safe point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestAbort {
    /// `$/cancelRequest`: answered with `RequestCancelled`.
    Cancelled,
    /// A notification changes what the request reads: answered with `ContentModified`.
    ContentModified,
}

#[allow(non_camel_case_types)]
#[derive(Debug, Clone, PartialEq)]
pub enum InitState {
    NOT_READY,
    PYTHON_READY,
    ODOO_READY,
}

/// What a module of the addons paths that is not loaded may provide (`modules_scope =
/// "dependencies"`), see [`SyncOdoo::defer_to_unloaded`].
#[derive(Debug, Clone, Copy)]
pub enum Unloaded<'a> {
    /// A module by name: `module.xml_id`, `@module/...` in JS, `module.Template`.
    Module(&'a str),
    /// A model by name: `env['model']`, a comodel, `_inherit`, the model of an XML/CSV record.
    Model(&'a str),
    /// A member (field, method) of a model: `record.member`.
    Member { model: &'a str, name: &'a str },
    /// Another definition of the method `name` of a model, in a class of it, of a model that inherits it, or of another parent of these.
    Override { model: &'a str, name: &'a str },
    /// Another definition of the method `name` of a class of `module` that is no model, in a class that inherits it.
    Subclass { module: &'a str, name: &'a str },
    /// A template by name: `static template = "..."`, `t-call`.
    Template(&'a str),
}

/// A tree searched from no path with what `SyncOdoo::get_symbol` found for it (see `SyncOdoo::tree_symbols`).
#[derive(Debug)]
struct TreeSymbols {
    files: Box<[Box<str>]>,
    content: Box<[Box<str>]>,
    symbols: Vec<SymbolKey>,
}

impl TreeSymbols {
    fn hash_of(tree: TreeStrSlice) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = rustc_hash::FxHasher::default();
        tree.0.hash(&mut hasher);
        tree.1.hash(&mut hasher);
        hasher.finish()
    }

    fn is(&self, tree: TreeStrSlice) -> bool {
        self.files.len() == tree.0.len()
            && self.content.len() == tree.1.len()
            && self.files.iter().zip(tree.0).all(|(mine, other)| **mine == **other)
            && self.content.iter().zip(tree.1).all(|(mine, other)| **mine == **other)
    }
}

#[derive(Debug, Clone)]
pub struct TypeshedWeakReferences {
    dict: Wk<SymbolKey>,
    tuple: Wk<SymbolKey>,
    set: Wk<SymbolKey>,
    list: Wk<SymbolKey>,
    string: Wk<SymbolKey>,
    boolean: Wk<SymbolKey>,
    int: Wk<SymbolKey>,
    float: Wk<SymbolKey>,
    complex: Wk<SymbolKey>,
    ellipsis: Wk<SymbolKey>,
    bytes: Wk<SymbolKey>,
    object: Wk<SymbolKey>,
}

impl Default for TypeshedWeakReferences {
    fn default() -> Self {
        Self::new()
    }
}

impl TypeshedWeakReferences {

    pub fn new() -> Self {
        Self {
            dict: Wk::null(),
            tuple: Wk::null(),
            set: Wk::null(),
            list: Wk::null(),
            string: Wk::null(),
            boolean: Wk::null(),
            int: Wk::null(),
            float: Wk::null(),
            complex: Wk::null(),
            ellipsis: Wk::null(),
            bytes: Wk::null(),
            object: Wk::null(),
        }
    }
}

/// Method names for the server's custom "$Odoo/..." LSP notifications, kept in one place so
/// call sites can't typo a raw string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OdooNotification {
    JsLsStatus,
    InvalidPythonPath,
    DiagnosticConfig,
    RestartNeeded,
    LoadingStatusUpdate,
    SetConfiguration,
    SetPid,
}

impl OdooNotification {
    /// What every method of the notifications that only an editor reads starts with
    pub const PREFIX: &'static str = "$Odoo/";

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::JsLsStatus => "$Odoo/jsLsStatus",
            Self::InvalidPythonPath => "$Odoo/invalid_python_path",
            Self::DiagnosticConfig => "$Odoo/diagnostic_config",
            Self::RestartNeeded => "$Odoo/restartNeeded",
            Self::LoadingStatusUpdate => "$Odoo/loadingStatusUpdate",
            Self::SetConfiguration => "$Odoo/setConfiguration",
            Self::SetPid => "$Odoo/setPid",
        }
    }
}

impl From<OdooNotification> for &'static str {
    fn from(notification: OdooNotification) -> Self {
        notification.as_str()
    }
}

impl std::fmt::Display for OdooNotification {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug)]
pub struct SyncOdoo {
    pub version: OdooVersion,
    pub python_version: Vec<u64>,
    /// `sys.platform` of the configured interpreter, if it could be run.
    pub python_platform: Option<String>,
    /// Filename suffixes the configured Python interpreter accepts for C
    /// extension modules, in CPython's own probe order (the value of
    /// `importlib.machinery.EXTENSION_SUFFIXES`). Used to detect compiled
    /// modules without globbing. Populated from the Python query in `init`;
    /// initialized to a platform default so non-Python init paths still work.
    pub python_ext_suffixes: Vec<String>,
    pub config: ConfigEntry,
    pub config_file: Option<ConfigView>,
    pub config_path: Option<String>,
    pub selected_config: Option<String>,
    pub entry_point_mgr: EntryPointMgr,
    pub has_odoo_main_entry: bool,
    pub has_valid_python: bool,
    pub main_entry_tree: Vec<OYarn>,
    pub stubs_dirs: Vec<String>,
    pub stdlib_dir: String,
    pub progress_token: i32,
    pub progress: crate::progress_reporter::ProgressState,
    pub file_mgr: FileMgr,
    pub modules: HashMap<OYarn, Wk<ModuleKey>>,
    pub model_mgr: ModelMgr,
    pub interrupt_rebuild: Arc<AtomicBool>,
    pub terminate_rebuild: Arc<AtomicBool>,
    pub current_request_id: Option<RequestId>,
    pub running_request_ids: Arc<Mutex<Vec<RequestId>>>, //Arc to Server mutex for cancellation support
    pub watched_file_updates: u32,
    pub build_scheduler: BuildScheduler,
    pub state_init: InitState,
    /// The files out of the workspace that were loaded and that are no longer on disk.
    pub deleted_paths: HashSet<String>,
    /// what to load again, with its parent and whether it is loaded by itself (not by what imports it)
    pub must_reload_paths: Vec<(Wk<FileSystemSymbolParent>, String, bool)>, // formerly Weak refs
    pub load_odoo_addons: bool, //indicate if we want to load odoo addons or not
    pub need_rebuild: bool, //if true, the next process_rebuilds will drop everything and rebuild everything
    pub import_cache: Option<ImportCache>,
    pub capabilities: lsp_types::ClientCapabilities,
    /// The client pulls the diagnostics of the files it has open (`textDocument/diagnostic`) and
    /// can be told to pull them again (`workspace/diagnostic/refresh`): they are not pushed.
    pub pull_diagnostics: bool,
    /// Diagnostics of an open file changed in pull mode: refresh asked at the end of the rebuild.
    pub diagnostics_refresh_pending: bool,
    pub encoding: PositionEncoding,
    pub opened_files: Vec<String>,
    pub symbol_table: SymbolTable,
    /// The expressions evaluated now were checked before: they give no diagnostics.
    pub evaluates_unchecked: bool,
    pub evaluation_search: Option<ReferenceTarget>, //If set, any evaluation will be check against this value. If evaluation matches, location is kept in evaluation_locations
    /// With the start of the expression of an attribute, when the location is that of its name only (`a.b.name`).
    pub evaluation_locations: Vec<(Location, Option<Position>)>,
    /// The hits of a search for every model (`ReferenceTarget::Models`), and the file they are the index of.
    pub evaluation_index: Vec<crate::features::references::ReferenceIndexHit>,
    pub evaluation_index_file: Option<SourceFileKey>,
    /// The hits of a search for every member of a name (`ReferenceTarget::Named`).
    pub evaluation_members: Vec<crate::features::references::MemberHit>,
    /// A search for a model, a field or a method reads the index of the files (`ReferenceIndexHit`,
    /// `MemberFileIndex`). Unset by the tests that compare it with the search that evaluates every file.
    pub reference_index: bool,
    /// What `get_symbol` found for a tree searched from no path (`typing.Self`, `enum.Enum`, `builtins`), by the
    /// hash of the tree: these searches, made for many expressions, walk the entry points and the tree each time.
    tree_symbols: Mutex<(u64, HashMap<u64, Vec<TreeSymbols>>)>,
    pub typeshed_weak_cache: TypeshedWeakReferences, //cache of weak references to important typeshed symbols, to avoid having to look for them in the graph for each evaluation
    pub functions_in_build: Vec<FunctionKey>, // functions whose ARCH or ARCH_EVAL is being built, innermost last
    pub member_cache: Option<MemberCache>, // enabled during read-only work, see `MemberCache`
    pub model_reader: Option<ModelReader>, // set while a file is evaluated or validated, see `ModelReader`
    languages_by_source: WeakMap<SourceFileKey, HashSet<String>>,
    language_dependents: WeakSet<SymbolKey>,
    /// The JS files with an import diagnostic (OLS06002, OLS06003), validated again when a JS file changes.
    js_import_dependents: WeakSet<SymbolKey>,
    /// For each JS file an import of which was checked: what it exports (hashed), and the files that import it.
    js_import_targets: HashMap<String, (u64, WeakSet<SymbolKey>)>,
    /// What the JS files on disk define besides their paths, see `js_validator`.
    pub(crate) js_defined: crate::core::js_validator::DefinedOnDisk,
    pre_parse_cache: Option<Arc<PreParseCache>>, // used by `build_modules`

    pub test_mode: bool,

    pub tsserver_bridge: Option<TsServerBridge>,
    pub js_templates: HashMap<String, WeakSet<XmlTemplateKey>>,
    pub component_mgr: ComponentMgr,
    /// The registry keys of the JS files ([`crate::core::js_registry`])
    pub js_registry: crate::core::js_registry::JsRegistryMgr,
    /// The registrations of the modules that are not loaded, and the files validated against a key (F-1, F-4)
    pub unloaded_keys: crate::core::js_registry::UnloadedKeys,
    pub key_users: crate::core::js_registry::KeyUsers,
    /// The members that `patch()` adds to classes ([`crate::core::js_patches`])
    pub js_patches: crate::core::js_patches::JsPatchMgr,
    /// The props and the components of the classes of the JS files ([`crate::core::js_components`])
    pub js_components: crate::core::js_components::JsComponentMgr,
    /// What the checks of the templates read, so that a change of it checks them again
    pub component_users: crate::core::js_component_users::ComponentUsers,
    /// The methods that conditions call as a check, which another class may override ([`crate::core::test_guards`])
    pub check_methods: crate::core::test_guards::CheckMethods,
    /// The lint configs of the JS files (`js_lint_config`, the project's, Odoo's profile).
    pub js_lint: Arc<JsLint>,
    /// Persistent index of all the modules of the addons paths (`modules_scope =
    /// "dependencies"` only): knows the modules that are not loaded.
    pub module_index: Option<crate::core::module_index::ModuleIndex>,
    /// A module was created after the initial indexing (new dependency, opened file...):
    /// the `auto_install` modules it triggers must be loaded too (`modules_scope = "dependencies"`).
    pub modules_added_at_runtime: bool,
    /// Find References is loading modules: the `auto_install` modules they trigger are not
    /// loaded by its rebuild, but by the one that follows the answer.
    pub auto_install_deferred: bool,
    /// Directory of the persisted module index files; `None`: the index is not persisted.
    pub module_index_cache_dir: Option<PathBuf>,
    /// Modules of the index that the workspace code references and that are not loaded yet:
    /// loaded once the build queues are empty (see [`SyncOdoo::defer_to_unloaded`]).
    pub requested_modules: std::collections::BTreeSet<OYarn>,
    /// `modules_scope = "dependencies"`: what Odoo would install for the workspace modules, as
    /// last computed (`unload_unneeded_modules`); empty when everything is loaded.
    pub workspace_closure: std::collections::HashSet<String>,
    /// A manifest changed, a file or directory was deleted, a workspace folder removed: the
    /// closure may have shrunk (checked once the rebuild has nothing else to do).
    pub closure_may_shrink: bool,
    /// The files to rebuild, and from which step, once a module of the index is loaded.
    pub module_waiters: HashMap<OYarn, WeakMap<SourceFileKey, BuildSteps>>,
    /// Modules of the index that could not be created (no longer on disk, name taken).
    pub unloadable_modules: HashSet<OYarn>,
    /// The request that runs with safe points ([`SyncOdoo::yield_point`]), if any.
    pub request_yield: Option<RequestYield>,
    /// Why the running request stopped: each later safe point of it stops too.
    pub request_abort: Option<RequestAbort>,
    /// Modules created by `load_index_modules` and not (fully) built because a request stopped,
    /// in load order, with whether their ARCH is loaded: built before anything else is loaded,
    /// and by the next rebuild.
    pub pending_modules: VecDeque<(ModuleKey, bool)>,
    /// A Find References stopped while it loaded modules: the next one finishes the loading
    /// (the `auto_install` modules), as if it had loaded them itself.
    pub references_loading_unfinished: bool,
    /// The messages that wait for the message processor, read at the safe points of a request.
    pub message_inbox: Option<crate::threads::MessageInbox>,
    /// A request is answered at a safe point of a Find References (`threads::serve_inline_requests`):
    /// the safe points, the rebuilds and the loading of modules do nothing meanwhile.
    pub serving_inline: bool,
}

unsafe impl Send for SyncOdoo {}

/// Where [`SyncOdoo::init_with_core`] takes the core of the server from: the server once the package `odoo` is loaded,
/// before the addons paths are added and the modules are loaded.
pub enum CoreSource<'a> {
    /// Loads it: what the real server does
    Build,
    /// Loads it, and gives a copy of it
    BuildAndKeep(&'a mut dyn FnMut(SyncOdoo)),
    /// A copy given before, from a configuration with the same Odoo, Python and stubs
    Copy(Box<SyncOdoo>),
}

/// Deep copy for tests.
impl Clone for SyncOdoo {
    fn clone(&self) -> Self {
        assert!(self.tsserver_bridge.is_none(), "cannot clone a SyncOdoo with a running tsserver bridge");
        Self {
            version: self.version,
            python_version: self.python_version.clone(),
            python_platform: self.python_platform.clone(),
            python_ext_suffixes: self.python_ext_suffixes.clone(),
            config: self.config.clone(),
            config_file: self.config_file.clone(),
            config_path: self.config_path.clone(),
            selected_config: self.selected_config.clone(),
            entry_point_mgr: self.entry_point_mgr.clone(),
            has_odoo_main_entry: self.has_odoo_main_entry,
            has_valid_python: self.has_valid_python,
            main_entry_tree: self.main_entry_tree.clone(),
            stubs_dirs: self.stubs_dirs.clone(),
            stdlib_dir: self.stdlib_dir.clone(),
            progress_token: self.progress_token,
            progress: self.progress.clone(),
            file_mgr: self.file_mgr.clone(),
            modules: self.modules.clone(),
            model_mgr: self.model_mgr.clone(),
            interrupt_rebuild: Arc::new(AtomicBool::new(self.interrupt_rebuild.load(Ordering::SeqCst))),
            terminate_rebuild: Arc::new(AtomicBool::new(self.terminate_rebuild.load(Ordering::SeqCst))),
            current_request_id: self.current_request_id.clone(),
            running_request_ids: Arc::new(Mutex::new(self.running_request_ids.lock().unwrap().clone())),
            watched_file_updates: self.watched_file_updates,
            build_scheduler: self.build_scheduler.clone(),
            state_init: self.state_init.clone(),
            deleted_paths: self.deleted_paths.clone(),
            must_reload_paths: self.must_reload_paths.clone(),
            load_odoo_addons: self.load_odoo_addons,
            need_rebuild: self.need_rebuild,
            import_cache: self.import_cache.clone(),
            capabilities: self.capabilities.clone(),
            pull_diagnostics: self.pull_diagnostics,
            diagnostics_refresh_pending: false,
            encoding: self.encoding,
            opened_files: self.opened_files.clone(),
            symbol_table: self.symbol_table.clone(),
            evaluates_unchecked: false,
            evaluation_search: self.evaluation_search.clone(),
            evaluation_locations: self.evaluation_locations.clone(),
            evaluation_index: vec![],
            evaluation_index_file: None,
            evaluation_members: vec![],
            reference_index: self.reference_index,
            tree_symbols: Mutex::new((0, HashMap::default())),
            typeshed_weak_cache: self.typeshed_weak_cache.clone(),
            functions_in_build: self.functions_in_build.clone(),
            member_cache: self.member_cache.clone(),
            model_reader: self.model_reader.clone(),
            languages_by_source: self.languages_by_source.clone(),
            language_dependents: self.language_dependents.clone(),
            js_import_dependents: self.js_import_dependents.clone(),
            js_import_targets: self.js_import_targets.clone(),
            js_defined: self.js_defined.clone(),
            pre_parse_cache: None,
            test_mode: self.test_mode,
            tsserver_bridge: None,
            js_templates: self.js_templates.clone(),
            component_mgr: self.component_mgr.clone(),
            js_registry: self.js_registry.clone(),
            unloaded_keys: self.unloaded_keys.clone(),
            key_users: self.key_users.clone(),
            js_patches: self.js_patches.clone(),
            js_components: self.js_components.clone(),
            component_users: self.component_users.clone(),
            check_methods: self.check_methods.clone(),
            js_lint: self.js_lint.clone(),
            module_index: self.module_index.clone(),
            modules_added_at_runtime: self.modules_added_at_runtime,
            auto_install_deferred: self.auto_install_deferred,
            module_index_cache_dir: self.module_index_cache_dir.clone(),
            requested_modules: self.requested_modules.clone(),
            workspace_closure: self.workspace_closure.clone(),
            closure_may_shrink: self.closure_may_shrink,
            module_waiters: self.module_waiters.clone(),
            unloadable_modules: self.unloadable_modules.clone(),
            request_yield: self.request_yield,
            request_abort: self.request_abort,
            pending_modules: self.pending_modules.clone(),
            references_loading_unfinished: self.references_loading_unfinished,
            message_inbox: None,
            serving_inline: self.serving_inline,
        }
    }
}

impl Default for SyncOdoo {
    fn default() -> Self {
        Self::new()
    }
}

/// The pseudo-modules of the XML ids of imported and exported records (`__import__.<id>`, `__export__.<id>`,
/// `BaseModel._load`, `ir.model.data`): they exist in the database only.
pub fn is_data_pseudo_module(name: &str) -> bool {
    matches!(name, "__import__" | "__export__")
}

/// Models and fields named `x_...` are created in the database (`ir.model`/`ir.model.fields` in state `manual`,
/// Odoo's `_is_manual_name`): the server cannot know them, so a model of that name that no module declares
/// is never reported as unknown.
pub fn is_manual_name(name: &str) -> bool {
    name.starts_with("x_")
}

/// A model that no module declares under its name but that may exist: a manual model ([`is_manual_name`]), or one
/// declared with an f-string `_name` of the same literal prefix (`f'export.{name}'` in a loop).
pub fn is_unlisted_model(session: &mut SessionInfo, name: &str) -> bool {
    if is_manual_name(name) {
        return true;
    }
    let st = session.st();
    let classes: Vec<ClassKey> = st
        .dynamic_model_prefixes
        .iter()
        .filter(|(_, prefix)| name.len() > prefix.len() && name.starts_with(prefix.as_str()))
        .filter_map(|(class, _)| class.upgrade(st))
        .collect();
    classes.into_iter().any(|class| may_be_model(session, class))
}

/// Whether a class may be a model: it inherits from `BaseModel`, or its bases are not known.
fn may_be_model(session: &mut SessionInfo, class: ClassKey) -> bool {
    if let Some(file) = session.st().get_file(class.into()) {
        BuildScheduler::build_now(session, file, BuildSteps::ARCH_EVAL);
        ClassSymbol::ensure_bases(session, class, file, &mut []);
    }
    let Some(SymbolKey::Class(base_model)) =
        crate::core::python_arch_eval_hooks::get_base_model_symbol(session.sync_odoo)
    else {
        return true;
    };
    session.st()[class].bases.is_empty() || ClassSymbol::inherits(session, class, base_model, &mut None)
}

/// A field that no class body declares on the model of class `model`: code may add it to the class
/// ([`RuntimeFields`]), or the database, when it is named `x_...`. Only on a model with Python classes, as a model
/// declared in XML data (`ir.model`) declares its fields there too.
pub fn may_be_added_field(session: &mut SessionInfo, model: SymbolKey, name: &str) -> bool {
    let SymbolKey::Class(class) = model else { return false };
    if RuntimeFields::may_give(session, class, name) {
        return true;
    }
    is_manual_name(name)
        && SymbolTable::get_member_symbol(session, model, name, None, false, true, false, true, false)
            .0
            .is_empty()
}

/// A name used as a field on a class of an abstract model (`models.AbstractModel`) that is a field of some model: the
/// methods of the abstract model run on the records of the concrete models that inherit it, which add the fields
/// it uses (`registry._field_triggers` skips abstract models). Any model counts, inheriting it or not. A name no model
/// has as a field is still an error.
pub fn is_field_of_some_model(session: &mut SessionInfo, class: SymbolKey, name: &str) -> bool {
    let st = session.st();
    if !matches!(class, SymbolKey::Class(class) if st[class]._model.as_ref().is_some_and(|model| model.is_abstract)) {
        return false;
    }
    let members: Vec<SymbolKey> = st
        .iter_all_classes()
        .filter(|other| st[*other]._model.is_some())
        .flat_map(|other| st.get_symbol(SymbolKey::Class(other), (&[] as &[&str], &[name]), u32::MAX))
        .collect();
    // a variable not evaluated yet may be a field
    members.into_iter().any(|member| {
        SymbolTable::is_field(session, member)
            || matches!(member, SymbolKey::Variable(variable) if session.st()[variable].evaluations.is_empty())
    })
}

/// [`may_be_added_field`] on the model named `model_name`.
pub fn may_be_added_field_of(session: &mut SessionInfo, model_name: &str, name: &str) -> bool {
    let Some(model) = session.model_mgr().get_model_key(model_name) else {
        return false;
    };
    if RuntimeFields::may_give_to_model(session, model, name) {
        return true;
    }
    if !is_manual_name(name) {
        return false;
    }
    let class = session.model_mgr()[model]
        .get_main_symbols(session, None)
        .find_map(|symbol| symbol.as_class_key());
    class.is_some_and(|class| may_be_added_field(session, class.into(), name))
}

/// A dotted path of fields of the model of `class` that an added field makes unknown: its first segment that is not
/// known may be one ([`may_be_added_field`]).
pub fn path_has_added_field(
    session: &mut SessionInfo,
    class: ClassKey,
    path: &str,
    from_module: Option<ModuleKey>,
) -> bool {
    let mut walker = DeepFieldEvalWalker::new(class.into(), from_module);
    for (index, segment) in path.split('.').enumerate() {
        let Some(model) = walker.get_model_symbol(session) else {
            return false;
        };
        if walker.get_model_fields(session, model, segment).is_empty() {
            let is_added = index > 0 && is_manual_name(segment) || may_be_added_field(session, model, segment);
            // code may be found later that adds it: the file is validated again then (`RuntimeFields::settle`)
            if !is_added
                && let Some(file) = session.st().get_file(class.into())
                && let SymbolKey::Class(model) = model
                && let Some(name) = session.st()[model]._model.as_ref().map(|model| model.name.clone())
                && let Some(model) = session.model_mgr().get_model_key(&name)
            {
                session.model_mgr_mut()[model].add_dependent(file);
            }
            return is_added;
        }
    }
    false
}

/// Which modules can hold a reference to the Python symbols that Find References searches.
pub struct ReferenceScope {
    /// The modules that define the symbols: only the code that can use them
    /// (`ModuleIndex::modules_reaching`) can reference them.
    pub targets: std::collections::HashSet<String>,
    /// A symbol in no module (Odoo itself, a library): the code of any module can use it.
    pub any_module: bool,
    /// A model, a field or a method of a model: the data files and the strings of the modules
    /// out of the workspace folders are searched too. The references to another symbol are
    /// found through the dependencies of the files, which are kept for workspace files only.
    pub outside_workspace: bool,
}

impl SyncOdoo {

    pub fn new() -> Self {

        Self {
            version: OdooVersion::default(),
            python_version: vec![0, 0, 0],
            python_platform: None,
            python_ext_suffixes: Vec::new(),
            config: ConfigEntry::new(),
            selected_config: None,
            config_file: None,
            config_path: None,
            entry_point_mgr: EntryPointMgr::new(),
            has_odoo_main_entry: false,
            has_valid_python: false,
            main_entry_tree: vec![],
            progress_token: 0,
            progress: Default::default(),
            file_mgr: FileMgr::new(),
            stubs_dirs: SyncOdoo::default_stubs(),
            stdlib_dir: SyncOdoo::default_stdlib(),
            modules: HashMap::default(),
            model_mgr: ModelMgr::new(),
            interrupt_rebuild: Arc::new(AtomicBool::new(false)),
            terminate_rebuild: Arc::new(AtomicBool::new(false)),
            current_request_id: None,
            running_request_ids: Arc::new(Mutex::new(vec![])),
            watched_file_updates: 0,
            build_scheduler: BuildScheduler::new(),
            state_init: InitState::NOT_READY,
            deleted_paths: HashSet::default(),
            must_reload_paths: vec![],
            load_odoo_addons: true,
            need_rebuild: false,
            import_cache: None,
            capabilities: lsp_types::ClientCapabilities::default(),
            pull_diagnostics: false,
            diagnostics_refresh_pending: false,
            encoding: PositionEncoding::Utf16,
            opened_files: vec![],
            symbol_table: SymbolTable::new(),
            evaluates_unchecked: false,
            evaluation_search: None,
            evaluation_locations: vec![],
            evaluation_index: vec![],
            evaluation_index_file: None,
            evaluation_members: vec![],
            reference_index: true,
            tree_symbols: Mutex::new((0, HashMap::default())),
            typeshed_weak_cache: TypeshedWeakReferences::new(),
            languages_by_source: WeakMap::new(),
            language_dependents: WeakSet::new(),
            js_import_dependents: WeakSet::new(),
            js_import_targets: HashMap::default(),
            js_defined: Default::default(),
            functions_in_build: vec![],
            member_cache: None,
            model_reader: None,
            pre_parse_cache: None,

            test_mode: false,
            tsserver_bridge: None,
            js_templates: HashMap::default(),
            component_mgr: ComponentMgr::default(),
            js_registry: Default::default(),
            unloaded_keys: Default::default(),
            key_users: Default::default(),
            js_patches: Default::default(),
            js_components: Default::default(),
            component_users: Default::default(),
            check_methods: Default::default(),
            js_lint: Arc::default(),
            module_index: None,
            modules_added_at_runtime: false,
            auto_install_deferred: false,
            module_index_cache_dir: crate::core::module_index::default_cache_dir(),
            requested_modules: Default::default(),
            workspace_closure: Default::default(),
            closure_may_shrink: false,
            module_waiters: HashMap::default(),
            unloadable_modules: HashSet::default(),
            request_yield: None,
            request_abort: None,
            pending_modules: VecDeque::new(),
            references_loading_unfinished: false,
            message_inbox: None,
            serving_inline: false,
        }
    }

    pub fn reset(session: &mut SessionInfo, config: ConfigEntry) {
        session.log_message(MessageType::INFO, S!("Resetting Database..."));
        info!("Resetting database...");
        session.sync_odoo.version = OdooVersion::default();
        session.sync_odoo.config = ConfigEntry::new();
        FileMgr::clear(session);//only reset files, as workspace folders didn't change
        session.sync_odoo.stubs_dirs = SyncOdoo::default_stubs();
        session.sync_odoo.stdlib_dir = SyncOdoo::default_stdlib();
        session.sync_odoo.modules = HashMap::default();
        session.sync_odoo.model_mgr.clear_models();
        session.sync_odoo.build_scheduler = BuildScheduler::new();
        session.sync_odoo.state_init = InitState::NOT_READY;
        session.sync_odoo.load_odoo_addons = true;
        session.sync_odoo.need_rebuild = false;
        session.sync_odoo.watched_file_updates = 0;
        session.sync_odoo.languages_by_source = WeakMap::new();
        session.sync_odoo.language_dependents = WeakSet::new();
        session.sync_odoo.tsserver_bridge = None;
        //drop all entries, except entries of opened files
        session.sync_odoo.entry_point_mgr.reset_entry_points(&mut session.sync_odoo.symbol_table, false);
        session.sync_odoo.component_mgr = ComponentMgr::default();
        session.sync_odoo.js_registry = Default::default();
        session.sync_odoo.unloaded_keys = Default::default();
        session.sync_odoo.key_users = Default::default();
        session.sync_odoo.js_patches = Default::default();
        session.sync_odoo.js_components = Default::default();
        session.sync_odoo.component_users = Default::default();
        session.sync_odoo.check_methods = Default::default();
        SyncOdoo::init(session, config);
    }

    pub fn default_stdlib() -> String {
        let next_to_exe = env::current_exe().unwrap().parent().unwrap().join("typeshed").join("stdlib");
        if next_to_exe.exists() {
            next_to_exe.sanitize()
        } else {
            env::current_dir().unwrap().join("typeshed").join("stdlib").sanitize()
        }
    }

    /// The stub directories, in search order: `additional_stubs` first, so that its corrections
    /// of typeshed (`decorator`) are found before typeshed's own stubs.
    pub fn default_stubs() -> Vec<String> {
        let mut result = vec![];
        let next_to_exe = env::current_exe().unwrap().parent().unwrap().join("additional_stubs");
        if next_to_exe.exists() {
            result.push(next_to_exe.sanitize());
        } else {
            result.push(env::current_dir().unwrap().join("additional_stubs").sanitize());
        }
        let next_to_exe = env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join("typeshed")
            .join("stubs");
        if next_to_exe.exists() {
            result.push(next_to_exe.sanitize());
        } else {
            result.push(env::current_dir().unwrap().join("typeshed").join("stubs").sanitize());
        }
        result
    }

    /// Gives the workspace folders to the JS lint. Whether they are other ones than before.
    pub fn set_lint_folders(session: &SessionInfo) -> bool {
        let folders = session
            .file_mgr()
            .get_processed_workspace_folders()
            .into_iter()
            .map(|(_, path)| PathBuf::from(path));
        session.sync_odoo.js_lint.set_folders(folders)
    }

    pub fn init(session: &mut SessionInfo, config: ConfigEntry) {
        Self::init_with_core(session, config, CoreSource::Build);
    }

    /// The server `fresh` with the core of another one: what belongs to the client, the configuration and the running
    /// requests is of `fresh`, what was read from Odoo is of `core`. Every field is named, so that a new one does not
    /// compile until its side is chosen.
    fn take_core(fresh: SyncOdoo, mut core: SyncOdoo) -> SyncOdoo {
        let SyncOdoo {
            config,
            config_file,
            config_path,
            selected_config,
            js_lint,
            load_odoo_addons,
            module_index_cache_dir,
            reference_index,
            test_mode,
            capabilities,
            pull_diagnostics,
            encoding,
            opened_files,
            progress,
            progress_token,
            interrupt_rebuild,
            terminate_rebuild,
            running_request_ids,
            current_request_id,
            request_yield,
            request_abort,
            message_inbox,
            file_mgr,
            version: _,
            python_version: _,
            python_platform: _,
            python_ext_suffixes: _,
            entry_point_mgr: _,
            has_odoo_main_entry: _,
            has_valid_python: _,
            main_entry_tree: _,
            stubs_dirs: _,
            stdlib_dir: _,
            modules: _,
            model_mgr: _,
            watched_file_updates: _,
            build_scheduler: _,
            state_init: _,
            deleted_paths: _,
            must_reload_paths: _,
            need_rebuild: _,
            import_cache: _,
            diagnostics_refresh_pending: _,
            symbol_table: _,
            evaluates_unchecked: _,
            evaluation_search: _,
            evaluation_locations: _,
            evaluation_index: _,
            evaluation_index_file: _,
            evaluation_members: _,
            tree_symbols: _,
            typeshed_weak_cache: _,
            functions_in_build: _,
            member_cache: _,
            model_reader: _,
            languages_by_source: _,
            language_dependents: _,
            js_import_dependents: _,
            js_import_targets: _,
            js_defined: _,
            pre_parse_cache: _,
            tsserver_bridge: _,
            js_templates: _,
            component_mgr: _,
            js_registry: _,
            unloaded_keys: _,
            key_users: _,
            js_patches: _,
            js_components: _,
            component_users: _,
            check_methods: _,
            module_index: _,
            modules_added_at_runtime: _,
            auto_install_deferred: _,
            requested_modules: _,
            workspace_closure: _,
            closure_may_shrink: _,
            module_waiters: _,
            unloadable_modules: _,
            pending_modules: _,
            references_loading_unfinished: _,
            serving_inline: _,
        } = fresh;
        core.file_mgr.take_workspace_folders(file_mgr);
        SyncOdoo {
            config,
            config_file,
            config_path,
            selected_config,
            js_lint,
            load_odoo_addons,
            module_index_cache_dir,
            reference_index,
            test_mode,
            capabilities,
            pull_diagnostics,
            encoding,
            opened_files,
            progress,
            progress_token,
            interrupt_rebuild,
            terminate_rebuild,
            running_request_ids,
            current_request_id,
            request_yield,
            request_abort,
            message_inbox,
            ..core
        }
    }

    /// [`Self::init`], with the core of the server loaded, loaded and kept, or copied (the tests of one process load
    /// Odoo once).
    pub fn init_with_core(session: &mut SessionInfo, config: ConfigEntry, core: CoreSource) {
        #[cfg(debug_assertions)]
        crate::constants::install_debug_ptr(&session.sync_odoo.symbol_table);

        session.sync_odoo.symbol_table.pre_allocate();
        info!("Initializing odoo");
        info!("Full Config: {:?}", config);
        let start_time = Instant::now();
        session.sync_odoo.state_init = InitState::NOT_READY;
        session.send_notification(OdooNotification::LoadingStatusUpdate, "start");
        crate::progress_reporter::begin_scope(session);
        session.sync_odoo.config = config;
        session.sync_odoo.js_lint = Arc::new(JsLint::new(
            session.sync_odoo.config.js_lint_config().map(PathBuf::from),
            session.sync_odoo.config.odoo_path().map(PathBuf::from),
        ));
        let (keep, copied) = match core {
            CoreSource::Build => (None, false),
            CoreSource::BuildAndKeep(keep) => (Some(keep), false),
            CoreSource::Copy(core) => {
                let fresh = std::mem::take(session.sync_odoo);
                *session.sync_odoo = SyncOdoo::take_core(fresh, *core);
                (None, true)
            }
        };
        SyncOdoo::set_lint_folders(session);
        if !copied {
            if session.sync_odoo.config.no_typeshed_stubs() {
                session.sync_odoo.stubs_dirs.clear();
            }
            for stub in session.sync_odoo.config.additional_stubs().iter() {
                session.sync_odoo.stubs_dirs.push(Path::new(stub).sanitize());
            }
            if !session.sync_odoo.config.stdlib().is_empty() {
                session.sync_odoo.stdlib_dir = Path::new(&session.sync_odoo.config.stdlib()).sanitize();
            }
        }
        info!("Using stdlib path: {}", session.sync_odoo.stdlib_dir);
        for stub in session.sync_odoo.stubs_dirs.iter() {
            let path = Path::new(stub);
            let found = match path.exists() {
                true  => "found",
                false => "not found",
            };
            info!("stub {:?} - {}", stub, found)
        }
        'python_check: {
            if copied {
                break 'python_check;
            }
            EntryPointMgr::add_entry_to_builtins(session, session.sync_odoo.stdlib_dir.clone());
            for stub_dir in session.sync_odoo.stubs_dirs.clone().iter() {
                EntryPointMgr::add_entry_to_public(session, stub_dir.clone());
            }
            let command = session.sync_odoo.config.python_command();
            let mappings = session.sync_odoo.config.path_mappings();
            let cache_root = crate::core::python_env::default_cache_root();
            let probe_start = Instant::now();
            let resolved = match crate::core::python_env::resolve(&command, &mappings, cache_root.as_deref()) {
                Ok(resolved) => resolved,
                Err(err) => {
                    warn!("Wrong python command: {}, error: {}", command.join(" "), err);
                    session.log_message(
                        MessageType::WARNING,
                        format!("Unable to use the Python interpreter '{}': {}", command.join(" "), err),
                    );
                    session.send_notification(OdooNotification::InvalidPythonPath, ());
                    break 'python_check;
                }
            };
            let summary = format!(
                "Python environment of '{}' {} in {} ms",
                command.join(" "),
                if resolved.from_cache {
                    "loaded from cache"
                } else {
                    "detected"
                },
                probe_start.elapsed().as_millis()
            );
            info!("{}", summary);
            session.log_message(MessageType::INFO, summary);
            for note in resolved.notes.iter() {
                info!("{}", note);
                session.log_message(MessageType::INFO, note.clone());
            }
            let env = resolved.env;
            for path in env.sys_path.iter() {
                let path = path.replace("\\\\", "\\");
                let pathbuf = Path::new(&path);
                if pathbuf.is_dir() {
                    let final_path = pathbuf.sanitize_cow();
                    session.log_message(MessageType::INFO, format!("Adding sys.path: {}", final_path));
                    EntryPointMgr::add_entry_to_public(session, final_path.to_string());
                }
            }
            session.sync_odoo.has_valid_python = true;
            // copies of the container used as they were: checked in the background, a restart
            // asked if the container changed them since (copied again then)
            let checks = crate::core::python_env::take_pending_checks();
            if !checks.is_empty() && !session.sync_odoo.test_mode {
                let sender = session.clone_sender();
                std::thread::spawn(move || {
                    let stale = crate::core::python_env::run_checks(checks);
                    for message in stale.iter() {
                        info!("{}", message);
                        let _ = send_notification_via(
                            &sender,
                            <lsp_types::notification::LogMessage as lsp_types::notification::Notification>::METHOD,
                            lsp_types::LogMessageParams {
                                typ: MessageType::INFO,
                                message: message.clone(),
                            },
                        );
                    }
                    if !stale.is_empty() {
                        let _ = send_notification_via(&sender, OdooNotification::RestartNeeded.as_str(), ());
                    }
                });
            }
            if env.version.len() >= 3 {
                session.sync_odoo.python_version = env.version.iter().take(3).copied().collect();
            }
            session.sync_odoo.python_platform = Some(env.platform);
            session.sync_odoo.python_ext_suffixes = env.ext_suffixes;
            info!(
                "Detected python version: {}.{}.{}",
                session.sync_odoo.python_version[0],
                session.sync_odoo.python_version[1],
                session.sync_odoo.python_version[2]
            );
            info!(
                "Detected python EXTENSION_SUFFIXES: {:?}",
                session.sync_odoo.python_ext_suffixes
            );
        }
        let tsserver_handle = if session.sync_odoo.config.is_javascript_disabled() {
            session.send_notification(OdooNotification::JsLsStatus, false);
            None
        } else {
            let client_sender = session.clone_sender();
            session.clone_sender_to_main().map(|sender| {
                let tsserver_cmd = session.sync_odoo.config.typescript_command();
                let odoo_path = session.sync_odoo.config.odoo_path().clone();
                let addons_paths = session.sync_odoo.config.addons_paths().to_vec();
                let ts_check = session.sync_odoo.config.ts_check();
                let test_mode = session.sync_odoo.test_mode;
                std::thread::spawn(move || {
                    let bridge = SyncOdoo::setup_and_start_tsserver(tsserver_cmd, sender, odoo_path, addons_paths, ts_check, test_mode);
                    let _ = send_notification_via(&client_sender, OdooNotification::JsLsStatus.into(), bridge.is_some());
                    bridge
                })
            })
        };
        crate::memprof::phase("builtins");
        if copied || SyncOdoo::load_builtins(session) {
            session.sync_odoo.state_init = InitState::PYTHON_READY;
            SyncOdoo::build_database(session, copied, keep);
        }
        if let Some(handle) = tsserver_handle {
            if session.sync_odoo.config.typescript_command_is_old_key() && !session.sync_odoo.config.typescript_command().is_empty() {
                session.send_config_diagnostic(ConfigDiagnosticAction::EXTEND, &[
                    ConfigDiagnosticMessage {
                        level: ConfigDiagnosticMessageLevel::WARNING,
                        message: "The configuration key tsserver_command is renamed to typescript_command, and now holds the command of TypeScript 7 (tsc), not of tsserver. Please rename it.".to_string(),
                    }
                ]);
            }
            match handle.join() {
                Ok(Some(bridge)) => {
                    // below 7 never gets here: TypeScript 6 does not speak LSP, the start fails
                    if bridge.major_version() == Some(7) && bridge.minor_version() == Some(0) {
                        session.send_config_diagnostic(ConfigDiagnosticAction::EXTEND, &[
                            ConfigDiagnosticMessage {
                                level: ConfigDiagnosticMessageLevel::WARNING,
                                message: format!("TypeScript version {} detected. Completion in import statements needs TypeScript 7.1 or later; the other javascript features work. You can install it with 'npm install -g typescript@latest' (TypeScript 7.1 or later).", bridge.version().unwrap_or_default()),
                            }
                        ]);
                    }
                    session.sync_odoo.tsserver_bridge = Some(bridge);
                },
                Ok(None) => {
                    let typescript_command = session.sync_odoo.config.typescript_command();
                    if !typescript_command.is_empty() { //if command is empty, do not show diagnostic, as the user probably wanted to disable TypeScript
                        if typescript_command == "tsc" { //if default value
                            session.send_config_diagnostic(ConfigDiagnosticAction::EXTEND, &[
                                ConfigDiagnosticMessage {
                                    level: ConfigDiagnosticMessageLevel::WARNING,
                                    message:
                                    "TypeScript unable to start. OdooLS needs TypeScript 7.1 or later: make sure that tsc of TypeScript 7.1 or later is installed and available in your PATH. You can install it with 'npm install -g typescript@latest' (TypeScript 7.1 or later). If you want to disable TypeScript, set the typescript_command configuration to an empty string.".to_string(),
                                }
                            ]);
                        } else {
                            session.send_config_diagnostic(ConfigDiagnosticAction::EXTEND, &[
                                ConfigDiagnosticMessage {
                                    level: ConfigDiagnosticMessageLevel::ERROR,
                                    message: format!("Unable to start TypeScript with the command: {}. OdooLS needs TypeScript 7.1 or later (tsc, run with --lsp --stdio); a TypeScript 6 tsc or tsserver does not work. You can install it with 'npm install -g typescript@latest' (TypeScript 7.1 or later).", typescript_command),
                                }
                            ]);
                        }
                    }
                },
                Err(error) => {
                    session.send_config_diagnostic(ConfigDiagnosticAction::EXTEND, &[
                    ConfigDiagnosticMessage {
                        level: ConfigDiagnosticMessageLevel::ERROR,
                        message: format!("TypeScript ended unexpectedly: {:?}. Most javascript features will not work. See logs for more information", error),
                    }
                ]);},
            }
        }
        crate::progress_reporter::end_scope(session);
        session.send_notification(OdooNotification::LoadingStatusUpdate, "stop");
        session.log_message(MessageType::INFO, format!("End of initialization. Time taken: {} ms", start_time.elapsed().as_millis()));
    }

    /// Start TypeScript and configure the project's `paths` for Odoo's `@addons/*` layout.
    /// Runs on a worker thread (see the call site) so it overlaps the Python build; takes owned
    /// config values because it cannot touch `session`.
    fn setup_and_start_tsserver(
        tsserver_cmd: String,
        sender_to_main: crossbeam_channel::Sender<ThreadMessage>,
        odoo_path: Option<String>,
        addons_paths: Vec<String>,
        ts_check: bool,
        test_mode: bool,
    ) -> Option<TsServerBridge> {
        if tsserver_cmd.is_empty() {
            return None;
        }
        info!("Starting TypeScript with command \"{}\"", tsserver_cmd);
        let mut bridge = match TsServerBridge::new(&tsserver_cmd, sender_to_main, ts_check) {
            Ok(bridge) => bridge,
            Err(err) => {
                warn!("Unable to start TypeScript for JS features: {}", err);
                return None;
            }
        };
        if test_mode {
            // several tests load the machine at once: a slow answer is said in the log (`[slow answer]`), not lost
            bridge.set_response_timeout(Duration::from_secs(60));
        }
        let mut addon_dirs: Vec<PathBuf> = vec![];
        if let Some(ref odoo_path) = odoo_path {
            addon_dirs.push(Path::new(odoo_path).join("addons"));
        }
        addon_dirs.extend(addons_paths.into_iter().map(PathBuf::from));
        let paths = generate_paths_map(&addon_dirs);
        bridge.open_external_project(paths);
        Some(bridge)
    }

    pub fn find_stdlib_entry_point(&self) -> EntryPointKey {
        for &entry_point in self.entry_point_mgr.builtins_entry_points().iter() {
            if self.entry_point_mgr[entry_point].path() == self.stdlib_dir {
                return entry_point;
            }
        }
        panic!("Unable to find stdlib entry point");
    }

    pub fn load_builtins(session: &mut SessionInfo) -> bool {
        let path = Path::new(&session.sync_odoo.stdlib_dir);
        let builtins_path = path.join("builtins.pyi");
        if !builtins_path.exists() {
            session.log_message(MessageType::ERROR, String::from("Unable to find builtins.pyi. Are you sure that typeshed has been downloaded. If you are building from source, make sure to initialize submodules with 'git submodule init' and 'git submodule update'."));
            error!("Unable to find builtins at: {}", builtins_path.sanitize_cow());
            return false;
        };
        let tree_builtins = path.to_tree();
        let entry_stdlib = session.sync_odoo.find_stdlib_entry_point();
        let disk_dir_builtins = session.st().get_symbol(session.ep_mgr()[entry_stdlib].root().into(), tree_builtins.as_slice(), u32::MAX);
        if disk_dir_builtins.is_empty() {
            panic!("Unable to find builtins disk dir symbol");
        }
        let parent = disk_dir_builtins[0].try_into().expect("Expected disk_dir_builtins[0] to be a DiskDirKey");
        let _builtins_rc_symbol = SymbolTable::create_from_path(session, &builtins_path, parent, false);
        BuildScheduler::queue(session, _builtins_rc_symbol.unwrap().unwrap_buildable_key());
        BuildScheduler::process_rebuilds(session, false)
    }

    fn build_database(session: &mut SessionInfo, core_is_loaded: bool, keep: Option<&mut dyn FnMut(SyncOdoo)>) {
        session.log_message(MessageType::INFO, String::from("Building Database"));
        crate::memprof::phase("base");
        let result = SyncOdoo::build_base(session, core_is_loaded, keep);
        if result {
            SyncOdoo::build_modules(session);
            SyncOdoo::report_shadowed_modules(session);
            if session.sync_odoo.module_index.is_some() {
                // modules_scope = "dependencies". The modules created while indexing (by an import
                // of a module outside the closure) may trigger `auto_install` modules, as the
                // modules created later do: a fresh start and a long session load the same.
                session.sync_odoo.modules_added_at_runtime = true;
                // Files opened while indexing, in modules outside the dependencies of the
                // workspace, then what the workspace code references in unloaded modules.
                let opened = SyncOdoo::load_modules_of_opened_files(session);
                if opened | SyncOdoo::load_on_demand(session) {
                    BuildScheduler::process_rebuilds(session, false);
                    let total = session.sync_odoo.module_index.as_ref().map_or(0, |index| index.len());
                    let message = format!(
                        "modules_scope = \"dependencies\": {} of {} modules loaded",
                        session.sync_odoo.modules.len(),
                        total
                    );
                    info!("{message}");
                    session.log_message(MessageType::INFO, message);
                }
            }
        }
        crate::memprof::phase("done");
        crate::allocator::release_free_memory();
        crate::memprof::phase("released");
        if DEBUG_SYMBOL_TABLE_METRICS {
            log_symbol_counts(session.st());
            log_slotmap_capacities(session.st());
            log_memory_usage();
        }
    }

    pub fn read_version(session: &mut SessionInfo, release_path: &Path) -> OdooVersion {
        let mut version = OdooVersion::new(14, 0, 0);
        let release_file = fs::read_to_string(release_path);
        let release_file = match release_file {
            Ok(release_file) => release_file,
            Err(_) => {
                session.log_message(MessageType::INFO, String::from("Unable to read release.py - Aborting"));
                return OdooVersion::default();
            }
        };
        for line in release_file.lines() {
            if line.starts_with("version_info = (") {
                let result = VERSION_REGEX.captures(line);
                match result {
                    Some(result) => {
                        let version_info = result.get(1).unwrap().as_str();
                        let version_info = version_info.split(", ").collect::<Vec<&str>>();
                        let major_str = version_info[0].replace("saas~", "").replace("'", "").replace(r#"""#, "");
                        version = OdooVersion::new(
                            major_str.parse().unwrap(),
                            version_info[1].parse().unwrap(),
                            version_info[2].parse().unwrap(),
                        );
                        break;
                    },
                    None => {
                        session.log_message(MessageType::ERROR, String::from("Unable to detect the Odoo version. Running the tool for the version 14"));
                        break;
                    }
                }
            }
        }
        version
    }

    fn build_base(session: &mut SessionInfo, core_is_loaded: bool, keep: Option<&mut dyn FnMut(SyncOdoo)>) -> bool {
        let addon_symbol = if core_is_loaded {
            Some(session.sync_odoo.addons_namespace().expect("a core that is copied has the namespace odoo.addons"))
        } else {
            SyncOdoo::build_core(session)
        };
        let Some(addon_symbol) = addon_symbol else {
            return false;
        };
        if let Some(keep) = keep {
            keep(session.sync_odoo.clone());
        }
        SyncOdoo::add_addons_paths(session, addon_symbol);
        true
    }

    /// Loads the package `odoo` without its addons; the namespace `odoo.addons`, `None` when Odoo cannot be used.
    fn build_core(session: &mut SessionInfo) -> Option<NamespaceKey> {
        let odoo_path = session.sync_odoo.config.odoo_path().clone();
        let Some(odoo_path) = odoo_path.filter(|odoo_path| Path::new(odoo_path).exists()) else {
            // a path that is configured and wrong is an error of the user; no path at all is a choice
            match session.sync_odoo.config.odoo_path() {
                Some(missing) => {
                    let message = format!("OdooLS: the configured odoo_path '{missing}' does not exist. Odoo features are disabled, files are analysed one by one.");
                    session.notify_user(MessageType::WARNING, message);
                },
                None => info!("Odoo path not provided. Continuing in single file mode"),
            }
            return None;
        };
        let odoo_sym = EntryPointMgr::set_main_entry(session, odoo_path.clone());
        let odoo_entry = session.sync_odoo.entry_point_mgr.main_entry_point().unwrap();
        session.sync_odoo.main_entry_tree = session.ep_mgr()[odoo_entry].tree().to_vec();
        let release_path = Path::new(&odoo_path).join("odoo/release.py");
        if !release_path.exists() {
            session.notify_user(MessageType::ERROR, format!("OdooLS: unable to find odoo/release.py in '{odoo_path}'. Check the odoo_path of your config. Odoo features are disabled."));
            return None;
        }
        let version = SyncOdoo::read_version(session, &release_path);
        if version.major == 0 {
            return None;
        }
        session.log_message(MessageType::INFO, format!("Odoo version: {}", version));
        if version.major < 14 {
            session.notify_user(MessageType::ERROR, format!("OdooLS: Odoo {version} is not supported (version 14 and above only). Odoo features are disabled."));
            return None;
        }
        session.sync_odoo.version = version;
        //build base
        let config_odoo_path = Path::new(&odoo_path);
        let odoo_sym = odoo_sym.expect("Expected odoo root symbol to be found");
        session.st_mut().set_is_external(odoo_sym, false);
        let odoo_sym: FileSystemSymbolParent = odoo_sym.try_into().expect("odoo root symbol to be a DiskDir");
        let odoo_odoo = SymbolTable::create_from_path(session, &config_odoo_path.join("odoo"), odoo_sym, false);
        let Ok(odoo_odoo) = odoo_odoo else {
            panic!("Not able to find odoo with given path. Aborting...");
        };
        match odoo_odoo {
            SymbolKey::PythonPackage(p) => {
                session.st_mut()[p].self_import = true;
                BuildScheduler::queue(session, odoo_odoo.unwrap_buildable_key());
            },
            SymbolKey::Namespace(ns) => {
                //starting from > 18.0, odoo is now a namespace. Start import project from odoo/__main__.py
                let main_file = SymbolTable::create_from_path(session, &config_odoo_path.join("odoo").join("__main__.py"),  ns.into(), false);
                let Ok(main_file) = main_file else {
                    panic!("Not able to find odoo/__main__.py. Aborting...");
                };
                let f = main_file.unwrap_file_key();
                session.st_mut()[f].self_import = true;
                BuildScheduler::queue(session, main_file.unwrap_buildable_key());
            },
            _ => panic!("Root symbol is not a package or namespace (> 18.0)")
        }
        session.sync_odoo.has_odoo_main_entry = true; // set it now has we need it to parse base addons
        if !BuildScheduler::process_rebuilds(session, false) {
            return None;
        }
        //search common odoo addons path
        let addon_symbols = session.sync_odoo.get_symbol(&odoo_path, (&["odoo", "addons"], &[]), u32::MAX);
        let addon_symbol = if let Some(&SymbolKey::Namespace(addon_ns)) = addon_symbols.first() {
            addon_ns
        } else {
            let odoo = session.sync_odoo.get_symbol(&odoo_path, (&["odoo"], &[]), u32::MAX);
            if odoo.is_empty() {
                session.notify_user(MessageType::WARNING, format!("OdooLS: Odoo not found in '{odoo_path}'. Check the odoo_path of your config. Odoo features are disabled."));
                session.sync_odoo.has_odoo_main_entry = false;
                return None;
            }
            //if we are > 18.1, odoo.addons is not imported automatically anymore. Let's try to import it manually
            let parent = odoo_odoo.try_into().expect("Expected odoo to be a package or namespace");
            let addons_folder = SymbolTable::create_from_path(session, &config_odoo_path.join("odoo").join("addons"), parent, false);
            if let Ok(SymbolKey::Namespace(addons_ns)) = addons_folder {
                addons_ns
            } else {
                session.notify_user(MessageType::WARNING, format!("OdooLS: unable to find odoo/addons in '{odoo_path}'. Check the odoo_path of your config. Odoo features are disabled."));
                session.sync_odoo.has_odoo_main_entry = false;
                return None;
            }
        };
        Some(addon_symbol)
    }

    /// The folders where the modules are looked for
    fn add_addons_paths(session: &mut SessionInfo, addon_symbol: NamespaceKey) {
        let Some(odoo_path) = session.sync_odoo.config.odoo_path() else {
            return;
        };
        let odoo_addon_path = Path::new(&odoo_path).join("addons");
        // The order of `odoo.addons.__path__` (`initialize_sys_path`), where the first module of a
        // name wins: `odoo/addons` (the package itself), the addons paths of the configuration,
        // then the `addons` folder of Odoo if they do not list it.
        let addons_paths = session.sync_odoo.config.addons_paths().clone();
        // the configuration resolves the symlinks of the addons paths: `<odoo>/addons` is compared resolved too
        let resolved = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let odoo_addons_resolved = resolved(&odoo_addon_path);
        let odoo_addons_listed = addons_paths
            .iter()
            .any(|addon| resolved(Path::new(addon)) == odoo_addons_resolved);
        for addon in addons_paths {
            let addon_path = Path::new(&addon);
            if addon_path.exists() {
                session.st_mut()[addon_symbol].add_path(addon_path.sanitize());
                EntryPointMgr::add_entry_to_addons(session, addon, vec![Sy!("odoo"), Sy!("addons")]);
            }
        }
        if odoo_addon_path.exists() {
            if session.sync_odoo.load_odoo_addons && !odoo_addons_listed {
                let path = odoo_addon_path.sanitize();
                session.st_mut()[addon_symbol].add_path(path.clone());
                EntryPointMgr::add_entry_to_addons(session, path,
                    vec![Sy!("odoo"), Sy!("addons")]);
            }
        } else {
            session.log_message(MessageType::WARNING, format!("Unable to find odoo addons path at {}. You can ignore this message if you use a nightly build or if your community addons are in another addon paths.", odoo_addon_path.sanitize_cow()));
        }
    }

    /// A module whose name an earlier addons path also has is not loaded by Odoo
    /// (`get_module_path` takes the first): said on its manifest. When the first one is removed while the server runs,
    /// the later one is loaded by `load_next_module_of_name`.
    fn report_shadowed_modules(session: &mut SessionInfo) {
        let Some(addons_symbol) = session.sync_odoo.addons_namespace() else {
            return;
        };
        let mut first_dir: HashMap<String, String> = HashMap::default();
        let mut seen_paths = HashSet::default();
        for addons_path in session.st()[addons_symbol].paths() {
            if !seen_paths.insert(addons_path.clone()) {
                continue;
            }
            let Ok(entries) = Path::new(&addons_path).read_dir() else {
                continue;
            };
            let mut names: Vec<String> = entries
                .flatten()
                .filter(|e| e.path().join("__manifest__.py").is_file())
                .filter_map(|e| e.file_name().to_str().map(str::to_string))
                .collect();
            names.sort();
            for name in names {
                match first_dir.get(&name) {
                    None => {
                        first_dir.insert(name, addons_path.clone());
                    }
                    Some(first) => {
                        let manifest = Path::new(&addons_path).join(&name).join("__manifest__.py").sanitize();
                        let first = first.clone();
                        SyncOdoo::publish_shadowed(session, &manifest, &name, &first);
                        warn!("module {name} of {addons_path} is not loaded: {first} comes first in the addons paths");
                    }
                }
            }
        }
    }

    fn build_modules(session: &mut SessionInfo) {
        let Some(addons_symbol) = session.sync_odoo.addons_namespace() else {
            let message = S!("OdooLS: Unable to find 'odoo/addons'. Check the addons_paths in your config or your file structure. Skipping addons loading...");
            warn!("{}", message);
            session.show_message(MessageType::WARNING, message);
            return;
        };
        let addons_path = session.st()[addons_symbol].paths();
        let allowed_modules = SyncOdoo::modules_to_load(session, &addons_path);
        let mut modules = vec![];
        for addon_path in addons_path.iter() {
            info!("searching modules in {}", addon_path);
            if Path::new(addon_path).exists() {
                //browse all dir in path
                for item in Path::new(addon_path).read_dir().expect("Unable to browse and odoo addon directory") {
                    if let Ok(item) = item
                        && item.file_type().unwrap().is_dir()
                        && !session.sync_odoo.modules.contains_key(item.file_name().to_string_lossy().as_ref())
                        && allowed_modules
                            .as_ref()
                            .is_none_or(|allowed| item.file_name().to_str().is_some_and(|n| allowed.contains(n)))
                            && let Ok(module_symbol) = SymbolTable::create_module_from_path(session, &item.path(), addons_symbol) {
                                modules.push(module_symbol);
                            }
                }
            }
        }
        let sorted_modules = SyncOdoo::sort_modules(session.st(), modules, |name| {
            SyncOdoo::is_module_loaded(session, addons_symbol, name)
        });
        let n_modules = sorted_modules.len();
        let main_entry = session.sync_odoo.get_main_entry();
        session.sync_odoo.import_cache = Some(ImportCache::default());
        // The functions built on demand while the modules are built would be invalidated again and again:
        // hold the invalidations of the sub functions until all modules are built.
        BuildScheduler::hold_sub_functions_invalidations(session, true);

        // For reporting purposes: progress is split between the two phases of this function: build (arch, arch_eval) and validation.
        const BUILD_PHASE_WEIGHT: u32 = 30; // %
        const VALIDATION_PHASE_WEIGHT: u32 = 100 - BUILD_PHASE_WEIGHT; // %
        let mut reporter = ProgressReporterPercentage::new("modules");

        // Pre-parser: Start reading/parsing files in separate thread.
        crate::memprof::phase("modules");
        let pre_parser = PreParser::new(session, &sorted_modules);
        session.sync_odoo.pre_parse_cache = Some(pre_parser.cache.clone());

        // Build modules (arch + arch_eval)
        for (i, module) in sorted_modules.into_iter().enumerate() {
            // report progress (n_modules > 0, otherwise loop wouldn't run)
            reporter.report_progress(session, i as u32 * BUILD_PHASE_WEIGHT / n_modules as u32);

            if let Some(mut builder) = PythonArchBuilder::new(session.st(), main_entry, module.into()) {
                BuildScheduler::defer_invalidations(session, |session| builder.load_arch(session));
            }
            // Drain build queues, skip validation
            while BuildScheduler::build_one(session, main_entry, false) {
                if session.sync_odoo.terminate_rebuild.load(Ordering::Relaxed) { return; }
            }

            // Update pre_parser on module build progress
            pre_parser.on_module_built(i);
            // Release build slack regularly so that it does not pile up until the end.
            if i % 64 == 63 {
                session.sync_odoo.symbol_table.shrink_to_fit();
            }
        }
        session.sync_odoo.symbol_table.shrink_to_fit();
        // Module-build phase done: tear down the pool (joins workers) and drop the cache.
        session.sync_odoo.pre_parse_cache = None;
        drop(pre_parser);

        SyncOdoo::retry_imports_of_core(session, main_entry, addons_symbol);

        // Run the held invalidations of sub functions
        BuildScheduler::hold_sub_functions_invalidations(session, false);
        SymbolTable::apply_pending_invalidations(session);
        crate::memprof::phase("validation");
        // Drain validation queue
        let total_items = BuildScheduler::validation_queue_len(session) as u32;
        while BuildScheduler::build_one(session, main_entry, true) {
            if session.sync_odoo.terminate_rebuild.load(Ordering::Relaxed) { return; }
            let items_left = BuildScheduler::validation_queue_len(session) as u32;
            // report progress (total_items > 0, otherwise loop wouldn't run)
            reporter.report_progress(session, BUILD_PHASE_WEIGHT + total_items.saturating_sub(items_left) * (VALIDATION_PHASE_WEIGHT) / total_items);
        }
        session.sync_odoo.import_cache = None;
        let shrink_start = std::time::Instant::now();
        session.sync_odoo.symbol_table.shrink_to_fit();
        info!("Symbol table compacted in {} ms", shrink_start.elapsed().as_millis());
        let modules_count = session.sync_odoo.modules.len();
        let message = match session.sync_odoo.module_index.as_ref() {
            Some(index) => format!(
                "End building modules. {} modules loaded, of {} in the addons paths",
                modules_count,
                index.len()
            ),
            None => format!("End building modules. {} modules loaded", modules_count),
        };
        info!("{message}");
        session.log_message(MessageType::INFO, message);
        session.sync_odoo.state_init = InitState::ODOO_READY;
        SyncOdoo::watch_lint_configs(session);
    }

    /// The files of Odoo itself are built before the addons paths are added to `odoo.addons`: what they import from
    /// a module there (`odoo/tests/common.py` and `odoo.addons.bus.websocket`) was not found. The files that import
    /// from a module now loaded are built again; no module is loaded for them.
    fn retry_imports_of_core(session: &mut SessionInfo, main_entry: EntryPointKey, addons: NamespaceKey) {
        let waiting: Vec<SourceFileKey> = session.ep_mgr()[main_entry]
            .not_found_symbols
            .iter_valid(session.st())
            .collect();
        for file in waiting {
            if session.st().find_module(file).is_some() {
                continue;
            }
            let found = |path: &[OYarn]| {
                matches!(path, [odoo, namespace, module, ..]
                if odoo == "odoo" && namespace == "addons" && SyncOdoo::is_module_loaded(session, addons, module))
            };
            let Some(step) = session
                .st()
                .not_found_paths(file)
                .iter()
                .filter(|(_, path)| found(path))
                .map(|(step, _)| *step)
                .min()
            else {
                continue;
            };
            let others: Vec<_> = session
                .st()
                .not_found_paths(file)
                .iter()
                .filter(|(_, path)| !found(path))
                .cloned()
                .collect();
            *session.st_mut().not_found_paths_mut(file) = others;
            SymbolTable::invalidate(session, file, step);
        }
    }

    /// True if the addons path of the module directory `dir` comes before that of `other` (Odoo takes the first).
    /// A directory whose parent is not among the addons paths gives false, with a warning.
    fn comes_before(session: &SessionInfo, dir: &Path, other: &Path) -> bool {
        let Some(addons) = session.sync_odoo.addons_namespace() else {
            return false;
        };
        let paths = session.st()[addons].paths();
        let rank = |d: &Path| {
            let parent = d.parent()?;
            let found = paths.iter().position(|p| Path::new(p) == parent);
            if found.is_none() {
                warn!("the parent of {} is not one of the addons paths, cannot tell which module comes first", d.display());
            }
            found
        };
        matches!((rank(dir), rank(other)), (Some(a), Some(b)) if a < b)
    }

    /// OLS04021 on `manifest`: the module `name` of the addons path `first` is the one Odoo loads, not this one.
    fn publish_shadowed(session: &mut SessionInfo, manifest: &str, name: &str, first: &str) {
        let diags = create_diag(session, DiagnosticCode::OLS04021, &[name, first], TextRange::default());
        let (_, file_info) = FileMgr::update_file_info(session, manifest, None, None, false);
        session.file_mgr_mut()[file_info].replace_diagnostics(DiagnosticSource::PY_ARCH, diags.into_iter().collect());
        FileInfo::publish_diagnostics(session, file_info);
    }

    /// With `modules_scope = "dependencies"`, the names of the modules to load: what Odoo
    /// would install for the modules found in the workspace (see
    /// [`ModuleIndex::install_closure`]). `None` means all of them: the other scope, or no
    /// module in the workspace (e.g. a workspace that is Odoo itself, or a single file).
    fn modules_to_load(
        session: &mut SessionInfo,
        addons_paths: &[String],
    ) -> Option<std::collections::HashSet<String>> {
        use crate::core::module_index::{self, ModuleIndex};
        if !session.sync_odoo.config.load_only_dependencies() {
            session.sync_odoo.module_index = None;
            return None;
        }
        let dirs: Vec<PathBuf> = addons_paths.iter().map(PathBuf::from).collect();
        // Addons paths in the temporary directory (throwaway checkouts) would leave a new file
        // in the user cache at every run: not persisted there.
        let default_dir = module_index::default_cache_dir();
        let cache_dir = session
            .sync_odoo
            .module_index_cache_dir
            .clone()
            .filter(|dir| Some(dir) != default_dir.as_ref() || !dirs.iter().any(|d| module_index::is_temporary(d)));
        let index = ModuleIndex::load_or_build(&dirs, cache_dir.as_deref());
        let workspace_modules = SyncOdoo::workspace_modules(session, &index);
        let allowed = if workspace_modules.is_empty() {
            let message = format!(
                "modules_scope = \"dependencies\": no module of the addons paths is in the workspace folders, so all \
                 of them ({}) are loaded, as with \"all\".",
                index.len()
            );
            info!("{message}");
            session.log_message(MessageType::INFO, message);
            None
        } else {
            let closure = index.install_closure(
                workspace_modules.iter().map(String::as_str),
                SyncOdoo::skips_country_modules(session),
            );
            if closure.len() >= index.len() {
                let message = format!(
                    "modules_scope = \"dependencies\": the modules of the workspace folders need every module of the \
                     addons paths ({}), so all of them are loaded, as with \"all\". Open the folder of your own \
                     modules as the workspace to load only what they need.",
                    index.len()
                );
                info!("{message}");
                session.log_message(MessageType::INFO, message);
                None
            } else {
                let message = format!(
                    "modules_scope = \"dependencies\": loading {} of {} modules ({} in the workspace)",
                    closure.len(),
                    index.len(),
                    workspace_modules.len()
                );
                info!("{message}");
                session.log_message(MessageType::INFO, message);
                session.sync_odoo.workspace_closure = closure.clone();
                Some(closure)
            }
        };
        session.sync_odoo.module_index = Some(index);
        allowed
    }

    /// The `skip_country_specific` of [`ModuleIndex::install_closure`] for the version of Odoo.
    ///
    /// [`ModuleIndex::install_closure`]: crate::core::module_index::ModuleIndex::install_closure
    fn skips_country_modules(session: &SessionInfo) -> bool {
        session.sync_odoo.version >= (18, 0)
    }

    /// What Odoo would install for the modules of `index` that are loaded.
    fn closure_of_loaded(
        session: &SessionInfo,
        index: &crate::core::module_index::ModuleIndex,
        addons: NamespaceKey,
    ) -> std::collections::HashSet<String> {
        let loaded = index.iter().filter(|e| SyncOdoo::is_module_loaded(session, addons, &e.name));
        index.install_closure(loaded.map(|e| e.name.as_str()), SyncOdoo::skips_country_modules(session))
    }

    /// The modules of the index that lie in a workspace folder. Paths are compared canonically:
    /// addons paths are canonicalized by the configuration, workspace folders are not (a
    /// workspace opened through a symlink would match nothing).
    ///
    /// Own modules next to Odoo in one folder (`project/odoo`, `project/custom` with `project` as
    /// the workspace): the modules of Odoo itself (under `odoo_path`) are not roots, they are
    /// loaded as dependencies of the others. Only when the workspace has no other module (it is
    /// Odoo itself) are they the roots.
    fn workspace_modules(session: &SessionInfo, index: &crate::core::module_index::ModuleIndex) -> Vec<String> {
        let workspace_dirs = SyncOdoo::canonical_workspace_dirs(session);
        let odoo = session
            .sync_odoo
            .config
            .odoo_path()
            .map(|p| std::fs::canonicalize(&p).unwrap_or_else(|_| PathBuf::from(p)));
        let mut of_odoo = vec![];
        let mut own = vec![];
        for entry in index.iter() {
            let path = std::fs::canonicalize(&entry.path).unwrap_or_else(|_| PathBuf::from(&entry.path));
            if !workspace_dirs.iter().any(|w| path.starts_with(w)) {
                continue;
            }
            if odoo.as_ref().is_some_and(|o| path.starts_with(o)) {
                of_odoo.push(entry.name.clone());
            } else {
                own.push(entry.name.clone());
            }
        }
        if own.is_empty() { of_odoo } else { own }
    }

    fn canonical_workspace_dirs(session: &SessionInfo) -> Vec<PathBuf> {
        session
            .file_mgr()
            .get_processed_workspace_folders()
            .into_iter()
            .map(|(_, path)| std::fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(path)))
            .collect()
    }

    pub fn is_module_loaded(session: &SessionInfo, addons: NamespaceKey, name: &str) -> bool {
        session.st()[addons]
            .get_child(name)
            .is_some_and(|s| matches!(s, SymbolKey::Module(_)))
    }

    /// Whether the module `name` is still to load: not loaded, nor known to be impossible to load.
    fn can_still_load(session: &SessionInfo, addons: NamespaceKey, name: &str) -> bool {
        !SyncOdoo::is_module_loaded(session, addons, name) && !session.sync_odoo.unloadable_modules.contains(name)
    }

    /// `modules_scope = "dependencies"`: the modules of the addons paths that provide `what` and
    /// are not loaded (nor known to be impossible to load). Empty with `"all"`, for a name the
    /// index does not know, or when every provider is loaded: a model "declared by a module
    /// that is not loaded" only when that module really is not loaded.
    pub fn unloaded_providers(session: &SessionInfo, what: &Unloaded) -> Vec<OYarn> {
        let (Some(index), Some(addons)) = (
            session.sync_odoo.module_index.as_ref(),
            session.sync_odoo.addons_namespace(),
        ) else {
            return vec![];
        };
        let candidates: Vec<String> = match what {
            Unloaded::Module(name) => index.get(name).map(|e| vec![e.name.clone()]).unwrap_or_default(),
            Unloaded::Model(model) => index.modules_declaring_model(model).to_vec(),
            Unloaded::Member { model, name } => index.modules_adding_member(model, name),
            Unloaded::Override { model, name } => index.modules_overriding_member(model, name),
            // the index has no class that is no model: what imports its module and spells the method
            Unloaded::Subclass { module, name } => {
                let mut importing = index.modules_importing(module);
                importing.retain(|m| SyncOdoo::can_still_load(session, addons, m));
                index.modules_mentioning(&importing, &[name.to_string()], false, true)
            }
            Unloaded::Template(name) => index.modules_declaring_template(name).to_vec(),
        };
        candidates
            .into_iter()
            .filter(|m| SyncOdoo::can_still_load(session, addons, m))
            .map(OYarn::from)
            .collect()
    }

    /// The single entry point of the validators for a check whose answer depends on what is
    /// loaded ("does this model / module / XML id / member exist anywhere?"), before they
    /// report that something is not found. True if `what` is provided by modules that are not
    /// loaded: they are requested, `requester` is rebuilt from `step` once they are loaded, and
    /// the caller reports nothing for `what` now. The rebuild runs the same check with the
    /// symbols of these modules, so the diagnostic is the one of `modules_scope = "all"`.
    /// Only for builds: a read-only request (hover, completion...) never loads modules.
    pub fn defer_to_unloaded(
        session: &mut SessionInfo,
        what: Unloaded,
        requester: SourceFileKey,
        step: BuildSteps,
    ) -> bool {
        if session.sync_odoo.module_index.is_none() {
            return false;
        }
        // Only for the files whose diagnostics are shown: the files of the other loaded modules
        // (built, not validated) do not load more modules.
        let path = session.st().file_path(requester);
        if !SyncOdoo::is_in_workspace_or_entry(session, path)
            && !session.sync_odoo.opened_files.iter().any(|p| p == path)
        {
            return false;
        }
        let providers = SyncOdoo::unloaded_providers(session, &what);
        if providers.is_empty() {
            return false;
        }
        // a step the requester has: XML and CSV files have no ARCH_EVAL, JS files only VALIDATION
        let step = match requester {
            SourceFileKey::JsFile(_) => BuildSteps::VALIDATION,
            SourceFileKey::XmlFile(_) | SourceFileKey::CsvFile(_) if step != BuildSteps::ARCH => BuildSteps::VALIDATION,
            _ => step,
        };
        for module in providers {
            let waiters = session.sync_odoo.module_waiters.entry(module.clone()).or_default();
            match waiters.entry(requester) {
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    if step < *e.get() {
                        e.insert(step);
                    }
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(step);
                }
            }
            if session.sync_odoo.requested_modules.insert(module.clone()) {
                info!(
                    "modules_scope = dependencies: {module} is needed for {what:?} ({})",
                    session.st().debug_path(requester.into())
                );
            }
        }
        true
    }

    /// [`SyncOdoo::defer_to_unloaded`] for a qualified XML id (`module.id`): its module.
    pub fn defer_xml_id(session: &mut SessionInfo, xml_id: &str, requester: SourceFileKey, step: BuildSteps) -> bool {
        match xml_id.split_once('.') {
            Some((module, id)) if !module.is_empty() && !id.contains('.') => {
                SyncOdoo::defer_to_unloaded(session, Unloaded::Module(module), requester, step)
            }
            _ => false,
        }
    }

    /// [`SyncOdoo::defer_to_unloaded`] for a template name: the modules whose XML files declare
    /// it (the index of the template names; its prefix need not be its module).
    pub fn defer_template_name(
        session: &mut SessionInfo,
        t_name: &str,
        requester: SourceFileKey,
        step: BuildSteps,
    ) -> bool {
        SyncOdoo::defer_to_unloaded(session, Unloaded::Template(t_name), requester, step)
    }

    /// `modules_scope = "dependencies"`, when the build queues are empty: (1) rebuild the files
    /// that waited for modules that are loaded (and fully built) now, or that cannot be loaded;
    /// (2) otherwise load the modules referenced by the workspace code and the `auto_install`
    /// modules that the loaded set triggers. Returns true if work may have been queued.
    pub fn load_on_demand(session: &mut SessionInfo) -> bool {
        if session.sync_odoo.module_index.is_none() || session.sync_odoo.state_init != InitState::ODOO_READY {
            return false;
        }
        if SyncOdoo::unload_unneeded_modules(session) {
            return true;
        }
        let Some(addons) = session.sync_odoo.addons_namespace() else {
            return false;
        };
        let ready: Vec<OYarn> = session
            .sync_odoo
            .module_waiters
            .keys()
            .filter(|m| !SyncOdoo::can_still_load(session, addons, m))
            .cloned()
            .collect();
        let mut to_rebuild: Vec<(SourceFileKey, BuildSteps)> = vec![];
        for module in ready {
            if let Some(waiters) = session.sync_odoo.module_waiters.remove(&module) {
                to_rebuild.extend(waiters.iter_valid(session.st()).map(|(file, step)| (file, *step)));
            }
        }
        if !to_rebuild.is_empty() {
            for (file, step) in to_rebuild {
                SymbolTable::invalidate(session, file, step);
            }
            return true;
        }
        // a stop keeps what is waiting: nothing is taken before the modules of an earlier stop are built
        if !SyncOdoo::finish_pending_modules(session) {
            return false;
        }
        let requested: Vec<String> = std::mem::take(&mut session.sync_odoo.requested_modules)
            .into_iter()
            .map(|m| m.to_string())
            .collect();
        let unloadable = session.sync_odoo.unloadable_modules.len();
        let loaded = SyncOdoo::load_index_modules(session, requested, "referenced by the workspace") > 0;
        // a module that could not be loaded (its directory is gone): its waiters are rebuilt in the next round, and
        // report what is not found
        let failed = session.sync_odoo.unloadable_modules.len() > unloadable;
        loaded | failed | SyncOdoo::load_triggered_auto_install(session)
    }

    /// `modules_scope = "dependencies"`, Find References: load the modules that are not loaded
    /// and whose files (Python, XML, CSV; with `js`, their JS files) spell one of `needles` (a
    /// reference spells the name of its target), so that the references found are those of
    /// `"all"`. With `whole_words`, a needle inside a longer word does not count. With `scope`,
    /// only the modules that can hold a reference are read (see
    /// [`ReferenceScope`]). True if modules were loaded.
    pub fn load_modules_mentioning(
        session: &mut SessionInfo,
        needles: &[String],
        js: bool,
        whole_words: bool,
        scope: Option<&ReferenceScope>,
    ) -> bool {
        let (Some(index), Some(addons)) = (
            session.sync_odoo.module_index.as_ref(),
            session.sync_odoo.addons_namespace(),
        ) else {
            return false;
        };
        let mut unloaded: Vec<String> = index
            .iter()
            .filter(|e| SyncOdoo::can_still_load(session, addons, &e.name))
            .map(|e| e.name.clone())
            .collect();
        if let Some(scope) = scope.filter(|_| !unloaded.is_empty()) {
            let reaching = (!scope.any_module).then(|| index.modules_reaching(&scope.targets));
            unloaded.retain(|name| {
                reaching.as_ref().is_none_or(|reaching| reaching.contains(name))
                    && (scope.outside_workspace
                        || index.get(name).is_some_and(|e| session.sync_odoo.file_mgr.is_in_workspace(&e.path)))
            });
        }
        let found = index.modules_mentioning(&unloaded, needles, js, whole_words);
        SyncOdoo::load_index_modules(session, found, "Find References") > 0
    }

    /// Build the modules that a stopped request left in `pending_modules`, before a caller of
    /// [`SyncOdoo::load_index_modules`] takes its input (a stop there would lose it). False if the
    /// request stopped (the rest is built by the next round; a delayed rebuild is requested).
    fn finish_pending_modules(session: &mut SessionInfo) -> bool {
        if session.sync_odoo.serving_inline {
            // load_index_modules loads nothing there: the caller takes no input
            return false;
        }
        if SyncOdoo::build_pending_modules(session, false) {
            return true;
        }
        session.request_delayed_rebuild();
        false
    }

    /// `modules_scope = "dependencies"`: create the modules `names` of the index that are not
    /// loaded yet and queue them for building (their own dependencies are loaded by the build).
    /// Returns the number of modules created; the caller processes the rebuilds.
    fn load_index_modules(session: &mut SessionInfo, names: impl IntoIterator<Item = String>, reason: &str) -> usize {
        // a request answered inside a Find References does not load modules
        if session.sync_odoo.serving_inline {
            return 0;
        }
        // the modules that a stopped request created and did not build come first, in their order
        if !SyncOdoo::build_pending_modules(session, false) {
            return 0;
        }
        let Some(addons) = session.sync_odoo.addons_namespace() else {
            return 0;
        };
        let Some(index) = session.sync_odoo.module_index.as_ref() else {
            return 0;
        };
        let mut to_create: Vec<(String, Option<PathBuf>)> = names
            .into_iter()
            .map(|name| {
                let path = index.get(&name).map(|e| PathBuf::from(&e.path));
                (name, path)
            })
            .collect();
        to_create.retain(|(name, _)| !SyncOdoo::is_module_loaded(session, addons, name));
        to_create.sort();
        to_create.dedup();
        let mut created = vec![];
        let mut created_keys = vec![];
        for (name, path) in to_create {
            let Some(path) = path else {
                session.sync_odoo.unloadable_modules.insert(OYarn::from(name));
                continue;
            };
            match SymbolTable::create_module_from_path(session, &path, addons) {
                Ok(module) => {
                    created_keys.push(module);
                    created.push(name);
                    continue;
                }
                Err(CreateError::NothingOnDisk) => warn!("module {name} is no longer at {}", path.sanitize_cow()),
                Err(CreateError::Existing(existing)) => warn!(
                    "unable to load module {name}: {:?} already holds the name",
                    existing.typ()
                ),
            }
            // its waiters are rebuilt (and report what is not found), and it is not asked again
            session.sync_odoo.unloadable_modules.insert(OYarn::from(name));
        }
        // built one after the other in the load order, as with "all" (`build_modules`): a module
        // reading a constant of another one (`from odoo.addons.cst.models.consts import NAME`)
        // finds it evaluated. Validation is left to the scheduler. A request that stops meanwhile
        // leaves the others in `pending_modules`.
        let sorted = SyncOdoo::sort_modules(session.st(), created_keys, |name| {
            SyncOdoo::is_module_loaded(session, addons, name)
        });
        // Many modules at once: worker threads read and parse their files ahead of the build, as
        // `build_modules` does (4 workers at most, a cache of 96 MB at most). Not nested in that one.
        let pre_parser = (sorted.len() >= PRE_PARSE_MIN_MODULES && session.sync_odoo.pre_parse_cache.is_none())
            .then(|| PreParser::new(session, &sorted));
        if let Some(pre_parser) = &pre_parser {
            session.sync_odoo.pre_parse_cache = Some(pre_parser.cache.clone());
        }
        session.sync_odoo.pending_modules.extend(sorted.into_iter().map(|module| (module, false)));
        SyncOdoo::build_pending_modules_ahead(session, false, pre_parser.as_ref());
        if pre_parser.is_some() {
            // also after a stop of the request: the payloads of the modules not built are dropped
            session.sync_odoo.pre_parse_cache = None;
        }
        drop(pre_parser);
        if !created.is_empty() {
            info!(
                "modules_scope = dependencies: loading {} more module(s) ({reason}): {}",
                created.len(),
                created.join(", ")
            );
            session.log_message(
                MessageType::INFO,
                format!(
                    "Loading {} more module(s) ({reason}): {}",
                    created.len(),
                    created.join(", ")
                ),
            );
        }
        created.len()
    }

    /// Build the modules of `pending_modules`, one after the other in their order: the ARCH of the
    /// module, then everything it queues (ARCH and ARCH_EVAL). False if the running request
    /// stopped at a safe point: what is not built stays in `pending_modules`. `interruptible`: the
    /// background rebuild, that stops too (false) when a request waits (`interrupt_rebuild`).
    pub fn build_pending_modules(session: &mut SessionInfo, interruptible: bool) -> bool {
        SyncOdoo::build_pending_modules_ahead(session, interruptible, None)
    }

    /// [`Self::build_pending_modules`], telling `pre_parser` (built for the modules of
    /// `pending_modules` in this order) which module is built.
    fn build_pending_modules_ahead(session: &mut SessionInfo, interruptible: bool, pre_parser: Option<&PreParser>) -> bool {
        let mut built = 0;
        if session.sync_odoo.pending_modules.is_empty() {
            return true;
        }
        let main_entry = session.sync_odoo.get_main_entry();
        let interrupted = |session: &SessionInfo| {
            interruptible && session.sync_odoo.request_yield.is_none()
                && session.sync_odoo.state_init == InitState::ODOO_READY
                && session.sync_odoo.interrupt_rebuild.load(Ordering::SeqCst)
        };
        while let Some(&(module, arch_loaded)) = session.sync_odoo.pending_modules.front() {
            if SyncOdoo::yield_point(session) == Yield::Abort || interrupted(session) {
                return false;
            }
            if !session.st().is_key_valid(module) {
                // unloaded meanwhile
                session.sync_odoo.pending_modules.pop_front();
                built += 1;
                continue;
            }
            if !arch_loaded {
                session.sync_odoo.pending_modules[0].1 = true;
                match PythonArchBuilder::new(session.st(), main_entry, module.into()) {
                    Some(mut builder) => BuildScheduler::defer_invalidations(session, |session| builder.load_arch(session)),
                    None => BuildScheduler::queue(session, BuildableSymbolKey::Module(module)),
                }
            }
            while BuildScheduler::build_one(session, main_entry, false) {
                if session.sync_odoo.terminate_rebuild.load(Ordering::Relaxed) {
                    break;
                }
                if SyncOdoo::yield_point(session) == Yield::Abort || interrupted(session) {
                    return false;
                }
            }
            session.sync_odoo.pending_modules.pop_front();
            if let Some(pre_parser) = pre_parser {
                pre_parser.on_module_built(built);
            }
            built += 1;
        }
        true
    }

    /// A safe point of a long request (Find References; rename and call hierarchy for the
    /// cancellation only): `Abort` if the request is cancelled or, for Find References, if a
    /// notification that changes the text of the documents waits behind it.
    /// Once stopped, every later safe point of the request stops too. Otherwise, for Find
    /// References, the requests of the inline list that wait in front of the others are answered
    /// here (`threads::serve_inline_requests`). `Continue` when no such request runs, and inside a
    /// request answered so. Called between two build items, two modules or two visited files:
    /// nothing is being built or searched there.
    pub fn yield_point(session: &mut SessionInfo) -> Yield {
        if session.sync_odoo.serving_inline {
            return Yield::Continue;
        }
        let Some(mode) = session.sync_odoo.request_yield else {
            return Yield::Continue;
        };
        if session.sync_odoo.request_abort.is_some() {
            return Yield::Abort;
        }
        if session.sync_odoo.is_request_cancelled() {
            session.sync_odoo.request_abort = Some(RequestAbort::Cancelled);
            return Yield::Abort;
        }
        // the server exits: the request does not wait for the end of its visit (its answer is RequestCancelled)
        if session.sync_odoo.terminate_rebuild.load(Ordering::SeqCst)
            || session.sync_odoo.message_inbox.as_ref().is_some_and(|inbox| inbox.has_shutdown())
        {
            session.sync_odoo.request_abort = Some(RequestAbort::Cancelled);
            return Yield::Abort;
        }
        if mode == RequestYield::References
            && session.sync_odoo.message_inbox.as_ref().is_some_and(|inbox| inbox.has_document_change())
        {
            session.sync_odoo.request_abort = Some(RequestAbort::ContentModified);
            return Yield::Abort;
        }
        if mode == RequestYield::References {
            crate::threads::serve_inline_requests(session);
        }
        Yield::Continue
    }

    /// `modules_scope = "dependencies"`, after modules were added at runtime: load the
    /// `auto_install` modules that the loaded set now triggers, as Odoo would install them
    /// (e.g. `sale_crm` once a module of the workspace depends on both `sale` and `crm`).
    /// Returns true if modules were queued.
    pub fn load_triggered_auto_install(session: &mut SessionInfo) -> bool {
        if session.sync_odoo.auto_install_deferred
            || !session.sync_odoo.modules_added_at_runtime
            || !SyncOdoo::finish_pending_modules(session)
            || session.sync_odoo.state_init != InitState::ODOO_READY
            || !std::mem::take(&mut session.sync_odoo.modules_added_at_runtime)
        {
            return false;
        }
        let Some(addons) = session.sync_odoo.addons_namespace() else {
            return false;
        };
        let Some(index) = session.sync_odoo.module_index.as_ref() else {
            return false;
        };
        let missing: Vec<String> = SyncOdoo::closure_of_loaded(session, index, addons)
            .into_iter()
            .filter(|name| !SyncOdoo::is_module_loaded(session, addons, name))
            .collect();
        SyncOdoo::load_index_modules(session, missing, "auto_install") > 0
    }

    /// `modules_scope = "dependencies"`: load the module of the index that contains `path`, if
    /// it is not loaded yet (a file of a module outside the dependencies of the workspace was
    /// opened). Returns true if it was queued.
    pub fn load_module_of_path(session: &mut SessionInfo, path: &Path) -> bool {
        let Some(index) = session.sync_odoo.module_index.as_ref() else {
            return false;
        };
        let Some(name) = index.module_of_path(path).map(|e| e.name.clone()) else {
            return false;
        };
        SyncOdoo::load_index_modules(session, [name], "file opened") > 0
    }

    /// [`SyncOdoo::load_module_of_path`] for the files opened while indexing.
    fn load_modules_of_opened_files(session: &mut SessionInfo) -> bool {
        let opened = session.sync_odoo.opened_files.clone();
        let mut loaded = false;
        for path in opened {
            loaded |= SyncOdoo::load_module_of_path(session, Path::new(&path));
        }
        loaded
    }

    /// `modules_scope = "dependencies"`, when the closure may have shrunk (`closure_may_shrink`: a
    /// dependency removed from a manifest, a workspace folder removed, a workspace module
    /// deleted): if a module of the last closure is no longer in it, the loaded modules outside
    /// it are unloaded, but those with a file open. The workspace files that reference one of
    /// them load it again when they are validated ([`SyncOdoo::defer_to_unloaded`]), so what stays
    /// loaded is what a start with this workspace would load. The dependencies of a loaded
    /// workspace module are those of its manifest as the editor has it. Returns true if modules
    /// were unloaded (their dependents are queued).
    pub fn unload_unneeded_modules(session: &mut SessionInfo) -> bool {
        if !std::mem::take(&mut session.sync_odoo.closure_may_shrink)
            || session.sync_odoo.state_init != InitState::ODOO_READY
        {
            return false;
        }
        let (Some(index), Some(addons)) = (
            session.sync_odoo.module_index.as_ref(),
            session.sync_odoo.addons_namespace(),
        ) else {
            return false;
        };
        // everything is loaded, as with "all"
        if session.sync_odoo.workspace_closure.is_empty() {
            return false;
        }
        let workspace_modules = SyncOdoo::workspace_modules(session, index);
        // no module left in the workspace: a start would load all of them (`modules_to_load`), none is unneeded
        if workspace_modules.is_empty() {
            return false;
        }
        let depends: HashMap<String, Vec<String>> = workspace_modules
            .iter()
            .filter_map(|name| match session.st()[addons].get_child(name) {
                Some(SymbolKey::Module(m)) => Some((
                    name.clone(),
                    session.st()[m].depends.iter().map(|(d, _)| d.to_string()).collect(),
                )),
                _ => None,
            })
            .collect();
        let closure = index.install_closure_with(
            workspace_modules.iter().map(String::as_str),
            SyncOdoo::skips_country_modules(session),
            |name| depends.get(name).cloned(),
        );
        let shrunk = session.sync_odoo.workspace_closure.iter().any(|m| !closure.contains(m));
        if !shrunk || closure.len() >= index.len() {
            session.sync_odoo.workspace_closure = closure;
            return false;
        }
        let opened: Vec<PathBuf> = session.sync_odoo.opened_files.iter().map(PathBuf::from).collect();
        let unneeded: Vec<(String, String)> = session.st()[addons]
            .children()
            .filter_map(|symbol| match symbol {
                SymbolKey::Module(m) if !closure.contains(session.st()[m].dir_name.as_str()) => {
                    Some((session.st()[m].dir_name.to_string(), session.st()[m].path.clone()))
                }
                _ => None,
            })
            .filter(|(_, path)| !opened.iter().any(|file| file.starts_with(path)))
            .collect();
        session.sync_odoo.workspace_closure = closure;
        if unneeded.is_empty() {
            return false;
        }
        let names: Vec<&str> = unneeded.iter().map(|(name, _)| name.as_str()).collect();
        info!(
            "modules_scope = dependencies: unloading {} module(s) the workspace no longer needs: {}",
            names.len(),
            names.join(", ")
        );
        session.log_message(
            MessageType::INFO,
            format!(
                "Unloading {} module(s) the workspace no longer needs: {}",
                names.len(),
                names.join(", ")
            ),
        );
        // the files using their models validate again, whatever their dependencies (a model of a
        // module outside them is reported, and its module loaded on demand, as at a start)
        let mut users: crate::weak_collections::WeakSet<SourceFileKey> = crate::weak_collections::WeakSet::new();
        if let Some(index) = session.sync_odoo.module_index.as_ref() {
            for (name, _) in unneeded.iter() {
                for model in index.models_of_module(name) {
                    if let Some(model_key) = session.model_mgr().get_model_key(&model) {
                        for user in session.model_mgr()[model_key].dependents.iter_valid(session.st()) {
                            users.insert(user);
                        }
                    }
                }
            }
        }
        for (_, path) in unneeded.iter() {
            // the XML ids their code creates go with them
            session.st_mut().dynamic_xml_ids.forget(path);
            SyncOdoo::unload_path(session, Path::new(path));
        }
        // those of the unloaded modules are gone
        for user in users.iter_valid(session.st()) {
            SymbolTable::invalidate(session, user, BuildSteps::VALIDATION);
        }
        true
    }

    /// `modules_scope = "dependencies"`, after the workspace folders changed: load what Odoo would install for the
    /// modules now in the workspace. Returns true if modules were queued.
    pub fn load_workspace_closure(session: &mut SessionInfo) -> bool {
        if session.sync_odoo.state_init != InitState::ODOO_READY {
            return false;
        }
        let Some(index) = session.sync_odoo.module_index.as_ref() else {
            return false;
        };
        let workspace_modules = SyncOdoo::workspace_modules(session, index);
        if workspace_modules.is_empty() {
            return false;
        }
        let closure = index.install_closure(
            workspace_modules.iter().map(String::as_str),
            SyncOdoo::skips_country_modules(session),
        );
        if !session.sync_odoo.workspace_closure.is_empty() {
            session.sync_odoo.workspace_closure.extend(closure.iter().cloned());
        }
        SyncOdoo::load_index_modules(session, closure, "workspace folders changed") > 0
    }

    /// `modules_scope = "dependencies"`: a module directory `dir` appeared under an addons path
    /// while the server runs. It is indexed, and loaded only if Odoo would install it with the
    /// workspace: it lies in a workspace folder, a loaded module needs it (a dependency that was
    /// missing, or an `auto_install` it completes), or the workspace code references it already.
    /// Otherwise the files that miss one of its models look for it again, and load it through
    /// [`SyncOdoo::defer_to_unloaded`] if they really reference it. Returns true if the module
    /// may be created (always with `"all"`).
    fn accept_new_module(session: &mut SessionInfo, dir: &Path) -> bool {
        if let Some(name) = dir.file_name().and_then(|n| n.to_str())
            && let Some(held) = session.sync_odoo.module_index.as_ref().and_then(|i| i.get(name)).map(|e| PathBuf::from(&e.path))
            && held != dir
            && SyncOdoo::comes_before(session, dir, &held)
        {
            // the module of an earlier addons path is back: it holds the name again
            session.sync_odoo.module_index.as_mut().unwrap().forget_module(name);
        }
        let Some(index) = session.sync_odoo.module_index.as_mut() else {
            return true;
        };
        let Some(name) = index.refresh_module(dir).map(|e| e.name.clone()) else {
            return true;
        };
        // it may be loaded now, if it could not be before
        session.sync_odoo.unloadable_modules.remove(name.as_str());
        let Some(addons) = session.sync_odoo.addons_namespace() else {
            return true;
        };
        let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        if SyncOdoo::canonical_workspace_dirs(session)
            .iter()
            .any(|w| canonical.starts_with(w))
            || session.sync_odoo.requested_modules.contains(name.as_str())
        {
            return true;
        }
        let index = session.sync_odoo.module_index.as_ref().unwrap();
        if SyncOdoo::closure_of_loaded(session, index, addons).contains(&name) {
            return true;
        }
        info!("modules_scope = dependencies: new module {name} is not loaded (not needed by the workspace)");
        SyncOdoo::rebuild_waiters_of(session, &name);
        false
    }

    /// `modules_scope = "dependencies"`: a file of a module of the index that is not loaded was
    /// created, changed or deleted on disk. Index that module again (with `"all"` the change is
    /// seen at once), and let the files that miss one of its models look for it again.
    pub fn refresh_unloaded_module_of_path(session: &mut SessionInfo, path: &Path) {
        let Some(addons) = session.sync_odoo.addons_namespace() else {
            return;
        };
        let Some(index) = session.sync_odoo.module_index.as_ref() else {
            return;
        };
        let Some(entry) = index.module_of_path(path) else {
            return;
        };
        if SyncOdoo::is_module_loaded(session, addons, &entry.name) {
            return;
        }
        let dir = PathBuf::from(&entry.path);
        let Some(index) = session.sync_odoo.module_index.as_mut() else {
            return;
        };
        let Some(name) = index.refresh_module(&dir).map(|e| e.name.clone()) else {
            return;
        };
        session.sync_odoo.unloadable_modules.remove(name.as_str());
        // the keys that its JS files register
        if path.extension().is_some_and(|ext| ext == "js") {
            crate::core::js_registry::UnloadedKeys::refresh_path(session, path);
        }
        SyncOdoo::rebuild_waiters_of(session, &name);
    }

    /// The files that miss one of the models or templates of the module `name` of the index look for it again, and those
    /// that rely on a method not being overridden.
    fn rebuild_waiters_of(session: &mut SessionInfo, name: &str) {
        let Some(index) = session.sync_odoo.module_index.as_ref() else {
            return;
        };
        let (models, templates) = (index.models_of_module(name), index.templates_of_module(name));
        crate::core::test_guards::CheckMethods::revalidate_users_of_unloaded(session);
        let main_entry = session.sync_odoo.get_main_entry();
        for model in models {
            EntryPoint::search_rebuild_for_models(session, main_entry, OYarn::from(model));
        }
        for template in templates {
            EntryPoint::search_rebuild_for_data_id(
                session,
                main_entry,
                crate::constants::MissingDataSource::TEMPLATE(OYarn::from(template)),
            );
        }
    }

    /// Sort modules by load order. A dependency that is not one of them and `is_loaded` before them is satisfied.
    fn sort_modules(
        symbol_table: &SymbolTable,
        modules: Vec<ModuleKey>,
        is_loaded: impl Fn(&str) -> bool,
    ) -> Vec<ModuleKey> {
        // Build name -> (symbol, dependencies) lookup
        let module_info: HashMap<OYarn, (ModuleKey, Vec<OYarn>)> = modules
            .into_iter()
            .map(|module_key| {
                let (name, depends) = {
                    let module_symbol = &symbol_table[module_key];
                    let name = module_symbol.name.clone();
                    let depends = module_symbol.depends.iter().map(|(d, _)| d.clone()).collect();
                    (name, depends)
                };
                (name, (module_key, depends))
            })
            .collect();

        // Build nodes for graph in (name, dependencies[]) format
        let mut nodes: Vec<(&str, Vec<&str>)> = module_info
            .iter()
            .map(|(name, (_, deps))| (name.as_str(), deps.iter().map(|s| s.as_str()).collect()))
            .chain([("base", vec![])]) // Include "base" for proper dependency resolution
            .collect();
        drop_loaded_dependencies(&mut nodes, is_loaded);

        let sort_result = sort_by_load_order(nodes);
        debug_assert!(sort_result.sorted.first() == Some(&"base"), "The first module after sorting should be 'base'");

        sort_result.sorted
            .iter()
            .skip(1) // skip "base"
            // Invalid modules (a missing dependency or a cycle) are appended after the valid ones;
            // a missing dependency is reported on the manifest.
            .chain(sort_result.invalid.iter())
            .map(|&name| module_info.get(name).expect("module should exist").0)
            .collect()
    }


    //search for a symbol with a tree local to an unknown entrypoint
    pub fn get_symbol(&self, from_path: &str, tree: TreeStrSlice, position: u32) -> Vec<SymbolKey> {
        // from no path and at no position: the same symbols as long as they exist (their file is not built again)
        let kept = from_path.is_empty() && position == u32::MAX;
        let hash = TreeSymbols::hash_of(tree);
        // nor are the symbols injected into a module, a function (`ExtSymbolStore::tree_changes`)
        let injected = self.symbol_table.ext_symbol_tree_changes();
        if kept
            && let Ok(mut trees) = self.tree_symbols.lock()
            && trees.0 != injected
        {
            *trees = (injected, HashMap::default());
        }
        if kept
            && let Ok(mut trees) = self.tree_symbols.lock()
            && let Some(found) = trees.1.get_mut(&hash)
        {
            match found.iter().position(|entry| entry.is(tree)) {
                Some(at) if found[at].symbols.iter().all(|&symbol| self.symbol_table.is_key_valid(symbol)) => {
                    return found[at].symbols.clone();
                }
                Some(at) => {
                    found.swap_remove(at);
                }
                None => {}
            }
        }
        //find which entrypoint to use
        for entry in self.entry_point_mgr.iter_all() {
            let entry_point = &self.entry_point_mgr[entry];
            if entry_point.is_public() || Path::new(from_path).starts_with(entry_point.path()) {
                let prefix = entry_point.addon_to_odoo_tree().unwrap_or(entry_point.tree());
                let tree_0: Vec<&str> = prefix.iter()
                    .map(|y| y.as_str())
                    .chain(tree.0.iter().copied())
                    .collect();
                let symbols = self.symbol_table.get_symbol(entry_point.root().into(), (&tree_0, tree.1), position);
                if !symbols.is_empty() {
                    // kept once their file has all its symbols
                    let complete = symbols.iter().all(|&symbol| {
                        self.symbol_table.get_file(symbol).is_some_and(|file| {
                            self.symbol_table.build_status(file.into(), BuildSteps::ARCH) == BuildStatus::DONE
                        })
                    });
                    if kept && complete && let Ok(mut trees) = self.tree_symbols.lock() && trees.0 == injected {
                        trees.1.entry(hash).or_default().push(TreeSymbols {
                            files: tree.0.iter().map(|part| Box::from(*part)).collect(),
                            content: tree.1.iter().map(|part| Box::from(*part)).collect(),
                            symbols: symbols.clone(),
                        });
                    }
                    return symbols;
                }
            }
        }
        //no valid entry point? that's wrong, an entry shoud have been created
        warn!("Unable to find symbol for entry: {} - tree: {:?}", from_path, tree);
        vec![]
    }

    /// Whether a main entry point currently exists. Derived from the entry manager so it can't
    /// go stale when the main entry is removed at runtime or by `reset`.
    pub fn has_main_entry(&self) -> bool {
        self.entry_point_mgr.main_entry_point().is_some()
    }

    pub fn get_main_entry(&self) -> EntryPointKey {
        self.entry_point_mgr.main_entry_point().expect("Unable to find main entry point")
    }

    /// The `odoo/addons` namespace, or None if odoo is not loaded (yet).
    pub fn addons_namespace(&self) -> Option<NamespaceKey> {
        let ep_mgr = &self.entry_point_mgr;
        let main_symbol = ep_mgr[ep_mgr.main_entry_point()?].get_symbol(&self.symbol_table)?;
        match self.symbol_table.get_symbol(main_symbol, (&["odoo", "addons"], &[]), u32::MAX).first() {
            Some(&SymbolKey::Namespace(addons)) => Some(addons),
            _ => None,
        }
    }

    /// Ensure that a function symbol's evaluations are as fully populated
    pub fn ensure_func_evaluations(session: &mut SessionInfo, function_key: FunctionKey) {
        SyncOdoo::ensure_evaluations(session, function_key, false);
    }

    /// Like `ensure_func_evaluations`, also for a function of an external file (stubs): the
    /// members of generic classes (`list.__getitem__`, `dict.get`...) are typed by their
    /// annotations, which the file's build does not evaluate for methods.
    pub fn ensure_generic_func_evaluations(session: &mut SessionInfo, function_key: FunctionKey) {
        SyncOdoo::ensure_evaluations(session, function_key, true);
    }

    /// Builds `function_key` up to ARCH_EVAL when it has no evaluation; `external`: also in an
    /// external file (stubs, libraries).
    fn ensure_evaluations(session: &mut SessionInfo, function_key: FunctionKey, external: bool) {
        let Some(func_file) = session.st().get_file(function_key.into()) else {
            return;
        };
        if session.st()[function_key].evaluations.is_empty()
            && (external || !session.st().is_external(func_file.into()))
        {
            // Run Arch eval on file, if possible, then run everything on the fn
            // until arch_eval
            BuildScheduler::build_now(session, func_file, BuildSteps::ARCH_EVAL);
            BuildScheduler::build_now(session, function_key, BuildSteps::ARCH);
            BuildScheduler::build_now(session, function_key, BuildSteps::ARCH_EVAL);
        }
    }

    /// Makes the evaluations of `f` ready for a call, an item or an iteration, and says whether
    /// they may be read. A method of an external file (stubs, libraries) is evaluated on demand
    /// when the receiver binds type variables (`bound`); without bindings it says nothing, as
    /// before generic types, even when another call evaluated it: the result does not depend on
    /// the order of the analysis.
    pub fn ensure_evaluations_for_use(session: &mut SessionInfo, f: FunctionKey, bound: bool) -> bool {
        if bound {
            SyncOdoo::ensure_generic_func_evaluations(session, f);
            return true;
        }
        SyncOdoo::ensure_func_evaluations(session, f);
        SyncOdoo::readable_without_bindings(session, f)
    }

    /// Whether the evaluations of `f` may be read when the receiver binds no type variable:
    /// not for a method of an external file (see `ensure_evaluations_for_use`).
    pub fn readable_without_bindings(session: &SessionInfo, f: FunctionKey) -> bool {
        let external = session
            .st()
            .get_file(f.into())
            .is_some_and(|file| session.st().is_external(file.into()));
        !(external
            && session
                .st()
                .get_in_parents(f.into(), &[crate::constants::SymType::CLASS], true)
                .is_some())
    }

    pub fn is_request_cancelled(&self) -> bool {
        if let Some(request_id) = self.current_request_id.as_ref() {
            return !self.running_request_ids.lock().unwrap().contains(request_id);
        }
        false
    }
    pub fn unload_path(session: &mut SessionInfo, path: &Path) {
        // Unloading a file can invalidate the same dependents many times (once per model it defines, and once
        // for the file itself): defer the invalidations to reset each dependent only once.
        // the loaded modules that `path` is, or the manifest of
        let gone_modules: Vec<(String, PathBuf)> = session
            .sync_odoo
            .modules
            .iter()
            .filter_map(|(name, module)| Some((name.to_string(), module.upgrade(session.st())?)))
            .filter(|(_, module)| {
                let dir = Path::new(&session.st()[*module].path);
                dir.starts_with(path) || dir.join("__manifest__.py") == path
            })
            .map(|(name, module)| (name, PathBuf::from(&session.st()[module].path)))
            .collect();
        BuildScheduler::defer_invalidations(session, |session| {
            Self::unload_path_impl(session, path);
            // a directory above the modules (an addons path, or its parent) only invalidates the namespace: the
            // modules under it are unloaded one by one
            for (_, dir) in gone_modules.iter().filter(|(_, dir)| dir != path && dir.starts_with(path)) {
                Self::unload_path_impl(session, dir);
            }
        });
        SymbolTable::apply_pending_invalidations(session);
        for (name, dir) in gone_modules {
            if !session.sync_odoo.modules.contains_key(name.as_str()) && !dir.join("__manifest__.py").is_file() {
                SyncOdoo::load_next_module_of_name(session, &name);
            }
        }
    }

    /// The module `name` is gone: the next module of that name in the addons paths is the one Odoo loads now. It is
    /// loaded (unless `modules_scope` leaves it out), its manifest loses OLS04021, and the modules after it are told
    /// which one comes first.
    fn load_next_module_of_name(session: &mut SessionInfo, name: &str) {
        let Some(addons) = session.sync_odoo.addons_namespace() else {
            return;
        };
        let mut seen_paths = HashSet::default();
        let mut found: Vec<(String, PathBuf)> = vec![];
        for addons_path in session.st()[addons].paths() {
            if !seen_paths.insert(addons_path.clone()) {
                continue;
            }
            let dir = Path::new(&addons_path).join(name);
            if dir.join("__manifest__.py").is_file() {
                found.push((addons_path, dir));
            }
        }
        let mut found = found.into_iter();
        let Some((first_path, first_dir)) = found.next() else {
            return;
        };
        let manifest = first_dir.join("__manifest__.py").sanitize();
        let (_, file_info) = FileMgr::update_file_info(session, &manifest, None, None, false);
        session.file_mgr_mut()[file_info].replace_diagnostics(DiagnosticSource::PY_ARCH, vec![]);
        FileInfo::publish_diagnostics(session, file_info);
        for (_, dir) in found {
            SyncOdoo::publish_shadowed(session, &dir.join("__manifest__.py").sanitize(), name, &first_path);
        }
        let tree_dir = first_dir.to_tree_path();
        if SyncOdoo::accept_new_module(session, &tree_dir)
            && let Some(module) = Odoo::create_or_replace_module(session, &tree_dir, addons)
        {
            BuildScheduler::queue(session, BuildableSymbolKey::Module(module));
        }
    }

    fn unload_path_impl(session: &mut SessionInfo, path: &Path) {
        // file/dir might no longer exist in file system, we can't stat it
        let entries = session.ep_mgr().iter_all().collect::<Vec<_>>();
        for entry in entries {
            // try path as a data or asset file
            if let Some(data_or_asset) = Self::find_data_or_asset_in_ep(session, entry, path) {
                if let Some(sym) = data_or_asset.upgrade(session.st()) {
                    SymbolTable::unload(session, sym);
                }
                continue;
            }
            // a file that its module does not import is its own entry, with a copy of what it imports
            // (`from .lib import x`): the copy is built again when its text changed (not when the file is opened), the
            // symbols that the other entries hold stay
            if Self::entry_holds_a_copy(session, entry, path) {
                let tree = session.ep_mgr()[entry].get_tree_for_entry(path);
                let copy = session
                    .st()
                    .get_symbol(session.ep_mgr()[entry].root().into(), tree.as_slice(), u32::MAX)
                    .first()
                    .copied();
                if let Some(copy) = copy
                    && Self::is_at_path(session, copy, path)
                    && let Some(file) = copy.as_source_file_key()
                {
                    // deleted: what imports it looks for it again
                    if !path.exists()
                        && let Ok(copy) = FileSystemSymbolKey::try_from(copy)
                    {
                        SymbolTable::unload(session, copy);
                        continue;
                    }
                    let text_hash = session
                        .file_mgr()
                        .get_file_info(&path.sanitize())
                        .map(|info| session.file_mgr()[info].file_info_ast.text_hash);
                    if text_hash.is_some_and(|hash| hash != session.st().get_processed_text_hash(file)) {
                        SymbolTable::invalidate(session, file, BuildSteps::ARCH);
                    }
                    continue;
                }
            }
            if session.ep_mgr()[entry].is_valid_for(path) {
                let tree = session.ep_mgr()[entry].get_tree_for_entry(path);
                let path_symbols = session.st().get_symbol(session.ep_mgr()[entry].root().into(), tree.as_slice(), u32::MAX);
                if let Some(&path_symbol) = path_symbols.first()
                    && Self::is_at_path(session, path_symbol, path)
                    && let Ok(file_or_dir) = FileSystemSymbolKey::try_from(path_symbol)
                {
                    let holds_modules = session
                        .sync_odoo
                        .addons_namespace()
                        .is_some_and(|addons| session.st().is_symbol_in_parents(addons.into(), path_symbol));
                    let importers = match session.st().in_workspace(path_symbol) {
                        true => vec![],
                        false => session.st().importers_out_of_workspace(
                            file_or_dir,
                            !holds_modules,
                            &Self::files_of_used_models(session),
                            &Self::open_files_out_of_workspace(session),
                        ),
                    };
                    if holds_modules {
                        // `odoo` and `odoo.addons` stay, with the modules in them
                        if let Some(package) = path_symbol.as_source_file_key() {
                            SymbolTable::invalidate(session, package, BuildSteps::ARCH);
                        }
                    } else {
                        // the `tests` package of a module, which no file imports: the module loads it (`load_tests`)
                        let tests_of = match path_symbol {
                            SymbolKey::PythonPackage(package) if session.st()[package].name == "tests" => {
                                match session.st()[package].parent() {
                                    FileSystemSymbolParent::Module(module) => Some(module),
                                    _ => None,
                                }
                            }
                            _ => None,
                        };
                        Self::keep_loaded(session, path_symbol, path);
                        SymbolTable::unload(session, file_or_dir);
                        if let Some(module) = tests_of {
                            ModuleSymbol::load_tests(module, session);
                        }
                    }
                    for (importer, step) in importers {
                        SymbolTable::invalidate(session, importer, step);
                    }
                    continue;
                }
            }
            // try path as a dir holding data or assets
            for data_or_asset in Self::find_nested_data_and_assets_in_ep(session, entry, path) {
                if let Some(sym) = data_or_asset.upgrade(session.st()) {
                    SymbolTable::unload(session, sym);
                }
            }
        }
    }

    /// The files open in the editor that are out of the workspace, in the main entry. Nothing is loaded or created to
    /// find them.
    pub(crate) fn open_files_out_of_workspace(session: &SessionInfo) -> HashSet<SourceFileKey> {
        let mut open = HashSet::default();
        for path in &session.sync_odoo.opened_files {
            let path = Path::new(path);
            // the first main entry that holds the path, as `symbol_of_file` finds it
            let Some(entry) = session.ep_mgr().iter_main().find(|&entry| {
                let entry = &session.ep_mgr()[entry];
                (entry.typ() == EntryPointType::MAIN || entry.addon_to_odoo_path().is_some()) && entry.is_valid_for(path)
            }) else {
                continue;
            };
            let tree = session.ep_mgr()[entry].get_tree_for_entry(path);
            let Some(&symbol) = session.st().get_symbol(session.ep_mgr()[entry].root().into(), tree.as_slice(), u32::MAX).first() else { continue };
            if Self::is_at_path(session, symbol, path)
                && let Some(file) = symbol.as_source_file_key()
                && !session.st().in_workspace(symbol)
            {
                open.insert(file);
            }
        }
        open
    }

    /// The files that declare the models the files of the workspace use, and those these inherit.
    pub(crate) fn files_of_used_models(session: &SessionInfo) -> HashSet<SourceFileKey> {
        let st = session.st();
        let mut models: Vec<ModelKey> = session
            .model_mgr()
            .iter_models()
            .map(|(_, &model)| model)
            .filter(|&model| {
                session.model_mgr()[model]
                    .dependents
                    .iter_valid(st)
                    .any(|file| st.in_workspace(file.into()))
            })
            .collect();
        let mut seen: HashSet<ModelKey> = models.iter().copied().collect();
        let mut files = HashSet::default();
        while let Some(model) = models.pop() {
            for class in session.model_mgr()[model].get_python_symbols(st) {
                files.extend(st.get_file(class.into()));
                let inherited = st[class]
                    ._model
                    .iter()
                    .flat_map(|model| model.inherit.iter().chain(model.inherits.iter().map(|(name, _)| name)));
                models.extend(
                    inherited
                        .filter_map(|name| session.model_mgr().get_model_key(name))
                        .filter(|&model| seen.insert(model)),
                );
            }
        }
        files
    }

    /// Whether `symbol`, found by the tree of `path`, is that of `path` and not of a file of the same module in another
    /// addons path.
    fn is_at_path(session: &SessionInfo, symbol: SymbolKey, path: &Path) -> bool {
        let st = session.st();
        let own = match symbol {
            SymbolKey::File(file) => &st[file].path,
            SymbolKey::PythonPackage(package) => &st[package].path,
            SymbolKey::Module(module) => &st[module].path,
            _ => return true,
        };
        let stem = |path: &Path| path.to_tree_path().with_extension("").sanitize();
        stem(Path::new(own)) == stem(path)
    }

    /// A file out of the workspace is loaded again after its change: what imports it is not known (only the
    /// dependencies inside the workspace are), and the models it declares would be missing until something imports it.
    fn keep_loaded(session: &mut SessionInfo, symbol: SymbolKey, path: &Path) {
        let st = session.st();
        let (parent, symbol_path): (Wk<FileSystemSymbolParent>, String) = match symbol {
            SymbolKey::File(file) if !st[file].self_import && !st.in_workspace(symbol) => {
                (Wk::from(st[file].parent()), st[file].path.clone())
            }
            SymbolKey::PythonPackage(package) if !st[package].self_import && !st.in_workspace(symbol) => {
                (Wk::from(st[package].parent()), st[package].path.clone())
            }
            _ => return,
        };
        match path.is_file() {
            true => session.sync_odoo.must_reload_paths.push((parent, symbol_path, false)),
            // when it is there again
            false => {
                session.sync_odoo.deleted_paths.insert(symbol_path);
            }
        }
    }

    /// When `path` is a file out of the workspace that was deleted: every file recorded so that is on the disk again is
    /// loaded again.
    fn reload_deleted(session: &mut SessionInfo, path: &Path) {
        let path = path.to_tree_path().sanitize();
        if !session.sync_odoo.deleted_paths.contains(&path) {
            return;
        }
        let mut deleted: Vec<String> = session.sync_odoo.deleted_paths.iter().cloned().collect();
        // a package before its files
        deleted.sort();
        for path in deleted {
            let on_disk = Path::new(&path);
            let Some(parent_path) = on_disk.parent().filter(|_| on_disk.exists()) else {
                continue;
            };
            let entries: Vec<EntryPointKey> = session
                .ep_mgr()
                .iter_all()
                .filter(|&entry| session.ep_mgr()[entry].is_valid_for(on_disk))
                .collect();
            let parent = entries.into_iter().find_map(|entry| {
                let tree = session.ep_mgr()[entry].get_tree_for_entry(parent_path);
                let found = session
                    .st()
                    .get_symbol(session.ep_mgr()[entry].root().into(), tree.as_slice(), u32::MAX)
                    .first()
                    .copied();
                match found? {
                    SymbolKey::Module(module) => Some(Wk::from(FileSystemSymbolParent::Module(module))),
                    SymbolKey::PythonPackage(package) => Some(Wk::from(FileSystemSymbolParent::PythonPackage(package))),
                    SymbolKey::Namespace(namespace) => Some(Wk::from(FileSystemSymbolParent::Namespace(namespace))),
                    _ => None,
                }
            });
            // otherwise with its package
            if let Some(parent) = parent {
                session.sync_odoo.must_reload_paths.push((parent, path.clone(), false));
                session.sync_odoo.deleted_paths.remove(&path);
            }
        }
    }

    /// Whether `path` resolves to at least one symbol, and every one of them is external.
    pub fn has_only_external_symbols(&self, path: &Path) -> bool {
        let symbols: Vec<SymbolKey> = self.entry_point_mgr.iter_all().filter_map(|entry| {
            let entry = &self.entry_point_mgr[entry];
            if !entry.is_valid_for(path) {
                return None;
            }
            let tree = entry.get_tree_for_entry(path);
            self.symbol_table.get_symbol(entry.root().into(), tree.as_slice(), u32::MAX).first().copied()
        }).collect();
        !symbols.is_empty() && symbols.iter().all(|&symbol| self.symbol_table.is_external(symbol))
    }

    /// Finds a data or JS file for a given `path` under `entry`.
    fn find_data_or_asset_in_ep(session: &mut SessionInfo, entry: EntryPointKey, path: &Path) -> Option<Wk<FileSystemSymbolKey>> {
        let entry_point = &session.ep_mgr()[entry];
        let path_str = path.sanitize_cow();
        if let Some(&data_sym) = entry_point.data_file_symbols.get(path_str.as_ref()) {
            return Some(data_sym.map_into());
        }
        if let Some(&js_sym) = entry_point.js_symbols.get(path_str.as_ref()) {
            return Some(js_sym.map_into());
        }
        None
    }

    /// Finds all data and JS files under `entry` whose paths are prefixed with `dir_path`.
    /// Useful for unloading data/assets under a dir.
    fn find_nested_data_and_assets_in_ep(session: &mut SessionInfo, entry: EntryPointKey, dir_path: &Path) -> Vec<Wk<FileSystemSymbolKey>> {
        let entry_point = &session.ep_mgr()[entry];
        let data = entry_point.data_file_symbols.iter()
            .filter(|(p, _)| Path::new(p).starts_with(dir_path))
            .map(|(_, &sym)| sym.map_into());
        let js = entry_point.js_symbols.iter()
            .filter(|(p, _)| Path::new(p).starts_with(dir_path))
            .map(|(_, &sym)| sym.map_into());
        data.chain(js).collect()
    }

    /// Side effects of unloading a symbol
    pub fn on_unload(session: &mut SessionInfo, symbol: SymbolKey) {
        // Invalidate dependents
        if let Some(source_file) = symbol.as_source_file_key() {
            if DEBUG_MEMORY {
                info!("Unloading symbol {:?} at {:?}", session.st().name(source_file), session.st().path(source_file));
            }
            let buildable_symbol = BuildableSymbolKey::from(source_file);
            // the XML ids its code creates go with it, though the file may still be on disk
            let path = session.st().path(source_file).to_string();
            session.st_mut().dynamic_xml_ids.forget(&path);
            SymbolTable::invalidate_dependents(session, source_file, session.st().first_step(buildable_symbol));
        }
        match symbol {
            //check if we should not reimport automatically
            SymbolKey::PythonPackage(package_key) => {
                let package = &session.st()[package_key];
                if package.self_import {
                    session
                        .sync_odoo
                        .must_reload_paths
                        .push((Wk::from(package.parent()), package.path.clone(), true));
                }
            },
            SymbolKey::File(file_key) => {
                let file = &session.st()[file_key];
                if file.self_import {
                    session
                        .sync_odoo
                        .must_reload_paths
                        .push((Wk::from(file.parent()), file.path.clone(), true));
                }
            },
            SymbolKey::JsFile(file_key) => {
                let file = &session.st()[file_key];
                if file.self_import {
                    let parent: FileSystemSymbolParent = match file.parent() {
                        JsFileParent::Module(module_key) => module_key.into(),
                        JsFileParent::DiskDir(disk_dir_key) => disk_dir_key.into(),
                    };
                    session
                        .sync_odoo
                        .must_reload_paths
                        .push((Wk::from(parent), file.path.clone(), true));
                }
                ModuleSymbol::on_js_file_unload(session, file_key);
            },
            SymbolKey::Module(module_key) => {
                let dir_name = session.sync_odoo.symbol_table[module_key].dir_name.clone();
                session.sync_odoo.modules.remove(&dir_name);
                // what it installs with other modules goes with it
                let st = session.st_mut();
                st.auto_install_modules.remove(&dir_name);
                st.module_depends.remove(&dir_name);
                st.manifests_generation += 1;
            },
            SymbolKey::Class(class_key) => {
                if let Some(model_data) = &session.st()[class_key]._model {
                    let model = session.model_mgr().get_model_key(&model_data.name);
                    if let Some(model_key) = model {
                        let module: Option<ModuleKey> = session.st().find_module(class_key);
                        Model::remove_symbol(session, model_key, class_key,  module);
                    }
                }
            },
            SymbolKey::XmlFile(_) | SymbolKey::CsvFile(_) => {
                let data_file = symbol.as_source_file_key().unwrap();
                ModuleSymbol::on_data_file_unload(session, data_file);
            },
            _ => {}
        }

    }
    /*
     * Give the symbol that is linked to the given path. As we consider that the file is opened, we do not search in entries that
     * could have it in dependencies but are not the main entry. If not found, create a new entry (is useful if the entry was dropped before
     * due to an inclusion in main entry then removed)
     */
    pub fn get_symbol_of_opened_file(session: &mut SessionInfo, path: &Path) -> Option<SourceFileKey> {
        SyncOdoo::symbol_of_file(session, path, true)
    }

    /// The symbol of the file `path` in the entry that holds it. When none does, with `create`, the file is made its
    /// own entry, built at once: not from within a build.
    pub(crate) fn symbol_of_file(session: &mut SessionInfo, path: &Path, create: bool) -> Option<SourceFileKey> {
        let path_str = path.sanitize_cow();
        // the URI of no file (`gitlens://...`)
        if !path.is_absolute() && !FileMgr::is_untitled(&path_str) {
            return None;
        }
        let path_in_tree = path.to_tree_path();
        for entry in session.ep_mgr().iter_main() {
            let sym_in_data = session.ep_mgr()[entry].data_file_symbols.get(path_str.as_ref()).cloned();
            if let Some(sym) = sym_in_data {
                if let Some(sym) = sym.upgrade(session.st()) {
                    return Some(sym);
                }
                continue;
            }
            if let Some(sym) = session.ep_mgr()[entry].js_symbols.get(path_str.as_ref()).cloned() {
                if let Some(sym) = sym.upgrade(session.st()) {
                    return Some(sym.into());
                }
                continue;
            }
            if (session.ep_mgr()[entry].typ() == EntryPointType::MAIN || session.ep_mgr()[entry].addon_to_odoo_path().is_some()) && session.ep_mgr()[entry].is_valid_for(path) {
                let tree = session.ep_mgr()[entry].get_tree_for_entry(path);
                let path_symbol = session.st().get_symbol(session.ep_mgr()[entry].root().into(), tree.as_slice(), u32::MAX);
                // of the same module in another addons path (OLS04021), which is the one that is loaded: not this file
                if path_symbol.is_empty() || !Self::is_at_path(session, path_symbol[0], path) {
                    continue;
                }
                return path_symbol[0].as_source_file_key();
            }
        }
        //Not found? Then return if it is matching a non-public entry strictly matching the file
        let mut found_an_entry = false; //there to ensure that a wrongly built entry would create infinite loop
        for &entry in session.ep_mgr().custom_entry_points().iter() {
            let sym_in_data = session.ep_mgr()[entry].data_file_symbols.get(path_str.as_ref()).cloned();
            if let Some(sym) = sym_in_data {
                if let Some(sym) = sym.upgrade(session.st()) {
                    return Some(sym);
                }
                continue;
            }
            let sym_in_js = session.ep_mgr()[entry].js_symbols.get(path_str.as_ref()).cloned();
            if let Some(sym) = sym_in_js {
                if let Some(sym) = sym.upgrade(session.st()) {
                    return Some(sym.into());
                }
                continue;
            }
            if !session.ep_mgr()[entry].is_public() && path_in_tree == Path::new(&session.ep_mgr()[entry].path()) {
                found_an_entry = true;
                let tree = session.ep_mgr()[entry].get_tree_for_entry(path);
                let path_symbol = session.st().get_symbol(session.ep_mgr()[entry].root().into(), tree.as_slice(), u32::MAX);
                if path_symbol.is_empty() {
                    continue;
                }
                return path_symbol[0].as_source_file_key();
            }
        }
        for &entry in session.ep_mgr().untitled_entry_points().iter() {
            if session.ep_mgr()[entry].path() == path_str {
                let name = path.with_extension("").components().next_back().unwrap().as_os_str().to_str().unwrap().to_string();
                let root = session.ep_mgr()[entry].root();
                let Some(SymbolKey::File(file)) = session.st()[root].module_symbols().get(name.as_str()).cloned() else {
                    continue;
                };
                return Some(file.into());
            }
        }
        if create && !found_an_entry {
            info!("Path {} not found. Creating new entry", path.to_str().expect("unable to stringify path"));
            if EntryPointMgr::create_new_custom_entry_for_path(session, &path_in_tree.sanitize_cow(), &path_str) {
                BuildScheduler::process_rebuilds(session, false);
                return SyncOdoo::get_symbol_of_opened_file(session, path)
            }
        }
        None
    }

    /*
    * Given a path, return a tree that is valid for main entry, transformed by relational entries if necessary
     */
    pub fn path_to_main_entry_tree(&self, path: &Path) -> Option<Tree> {
        for entry in self.entry_point_mgr.iter_main() {
            let entry_point = &self.entry_point_mgr[entry];
            if (entry_point.typ() == EntryPointType::MAIN || entry_point.addon_to_odoo_path().is_some()) && entry_point.is_valid_for(path) {
                return Some(entry_point.get_tree_for_entry(path));
            }
        }
        None
    }

    pub fn get_main_entry_tree(&self, symbol_key: impl Into<SymbolKey>) -> Tree {
        let symbol_key = symbol_key.into();
        let mut tree = self.symbol_table.get_tree(symbol_key);
        let odoo_tree = &self.main_entry_tree;
        if tree.0.starts_with(odoo_tree) {
            tree.0.drain(0..odoo_tree.len());
        }
        tree
    }

    pub fn match_tree_from_any_entry(&self, symbol_key: SymbolKey, tree: TreeStrSlice) -> bool {
        let symbol_table = &self.symbol_table;
        // the last name of the tree is that of the symbol: most symbols are told apart without their tree
        if let Some(name) = tree.1.last().or(tree.0.last())
            && symbol_table.try_name(symbol_key).is_some_and(|own| own.as_str() != *name)
        {
            return false;
        }
        let (mut self_tree, entry) = symbol_table.get_tree_and_entry(symbol_key);
        'outer: for entry in self.entry_point_mgr.iter_for_import(entry) {
            let entry_tree = &self.entry_point_mgr[entry].tree();
            if entry_tree.len() > self_tree.0.len() {
                continue;
            }
            for (index, tree_el) in entry_tree.iter().enumerate() {
                if self_tree.0[index] != *tree_el {
                    continue 'outer;
                }
            }
            return Tree(self_tree.0.split_off(entry_tree.len()), self_tree.1) == tree;
        }
        false
    }

    /// Check if the given path is in the workspace or any custom entry point.
    pub fn is_in_workspace_or_entry(session: &SessionInfo, path: &str) -> bool {
        if session.sync_odoo.file_mgr.is_in_workspace(path) {
            return true;
        }
        for &entry in session.sync_odoo.entry_point_mgr.custom_entry_points().iter() {
            if path == session.ep_mgr()[entry].path() {
                return true
            }
        }
        false
    }

    /// True when the entry is a custom entry that holds a copy of the file at `path`, not the file
    /// itself: the entry of an open standalone file builds a copy of each file it imports.
    pub fn entry_holds_a_copy(session: &SessionInfo, entry: EntryPointKey, path: &Path) -> bool {
        let entry = &session.ep_mgr()[entry];
        entry.typ() == EntryPointType::CUSTOM && !entry.is_valid_for(path)
    }

    /// True when the file symbol is a copy built for another custom entry. A copy does not write the
    /// diagnostics of its path and is not validated: the URI has one publisher, the file's own entry.
    pub fn is_entry_copy(session: &SessionInfo, file: SourceFileKey) -> bool {
        let entry = session.st().get_entry(file);
        Self::entry_holds_a_copy(session, entry, Path::new(session.st().file_path(file)))
    }

    pub fn is_in_main_entry(session: &mut SessionInfo, path: &[OYarn]) -> bool{
        path.starts_with(session.sync_odoo.main_entry_tree.as_slice())
    }

    fn is_non_main_manifest_file(symbol_table: &SymbolTable, entry_point_mgr: &EntryPointMgr, file_symbol: SourceFileKey, file_path_buff: &Path) -> bool {
        !entry_point_mgr[symbol_table.get_entry(file_symbol)].is_main()
        && file_path_buff.components().next_back()
            .is_some_and(|c| c.as_os_str().to_str().is_some_and(|s| s == "__manifest__.py"))
    }

    /// `raw`: the capabilities as the client sent them, for what `lsp_types` reads under another
    /// name than the protocol (`workspace.diagnostics`, which it reads as `workspace.diagnostic`).
    pub fn load_capabilities(&mut self, capabilities: &lsp_types::ClientCapabilities, raw: &serde_json::Value) {
        info!("Client capabilities: {:?}", capabilities);
        self.capabilities = capabilities.clone();
        self.pull_diagnostics = Self::pulls_diagnostics(capabilities, raw);
        self.calculate_encoding();
    }

    /// The client pulls the diagnostics (`textDocument.diagnostic`) and can be asked to pull them
    /// again (`workspace.diagnostics.refreshSupport`, LSP 3.17; also read as `workspace.diagnostic`).
    pub fn pulls_diagnostics(capabilities: &lsp_types::ClientCapabilities, raw: &serde_json::Value) -> bool {
        let refresh = [
            "/workspace/diagnostics/refreshSupport",
            "/workspace/diagnostic/refreshSupport",
        ]
        .iter()
        .any(|pointer| raw.pointer(pointer).and_then(serde_json::Value::as_bool) == Some(true));
        capabilities
            .text_document
            .as_ref()
            .is_some_and(|t| t.diagnostic.is_some())
            && refresh
    }

    fn calculate_encoding(&mut self) {
        let maybe_client_encoding = self.capabilities
        .general
        .as_ref()
        .and_then(|general_capabilities| general_capabilities.position_encodings.as_ref())
        .and_then(|encodings| {
            encodings
                .iter()
                .filter_map(|encoding| {
                    if encoding == &PositionEncodingKind::UTF8 {
                        Some((2, PositionEncoding::Utf8))
                    } else if encoding == &PositionEncodingKind::UTF16 {
                        Some((0, PositionEncoding::Utf16))
                    } else if encoding == &PositionEncodingKind::UTF32 {
                        Some((1, PositionEncoding::Utf32))
                    } else {
                        None
                    }
                })
                .max_by_key(|(ord, _)| *ord) // this selects the highest priority position encoding
                // Order is UTF8 > UTF32 > UTF16
                // Because Ruff prefers UTF8, UTF32 has constant size, and UTF16 is the default and is mandatory
        });
        if let Some((_, encoding)) = maybe_client_encoding {
            self.encoding = encoding;
        }
    }

    /**
     * search for an xml_id in the already registered xml files.
     * */
    pub fn get_xml_ids(session: &mut SessionInfo, from_file: SourceFileKey, xml_id: &str, range: TextRange, diagnostics: &mut Vec<Diag>) -> WeakSet<XmlId> {
        if !session.ep_mgr()[session.st().get_entry(from_file)].is_main() {
            return WeakSet::new();
        }
        let id_split = xml_id.split(".").collect::<Vec<&str>>();
        let mut module = None;
        if id_split.len() == 1 {
            // If no module name, we are in the current module
            module = session.st().find_module(from_file);
        } else if id_split.len() == 2 {
            // Try to find the module by name
            if let Some(&m) = session.sync_odoo.modules.get(*id_split.first().unwrap()) {
                module = m.upgrade(session.st());
            }
        } else if id_split.len() > 2 {
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS05051, &[xml_id], range));
            return WeakSet::new();
        }
        let Some(module_key) = module else {
            return WeakSet::new();
        };
        ModuleSymbol::get_xml_id(session.st(), module_key, id_split.last().unwrap()).unwrap_or_default()
    }

    /// The model of the records of the `ir.model.data` entries the registry builds at install
    /// time, never declared in the sources: `base.module_<name>` (`ir.module.module`),
    /// `base.module_category_<name>`, `field_<model>__<field>`, `selection__<model>__...`,
    /// `constraint_<table>_<name>`.
    pub fn generated_xml_id_model(session: &SessionInfo, module_name: &str, xml_id: &str) -> Option<&'static str> {
        if module_name == "base" && xml_id.starts_with("module_category_") {
            Some("ir.module.category")
        } else if module_name == "base" && xml_id.starts_with("module_") {
            Some("ir.module.module")
        } else if xml_id.starts_with("selection__") {
            Some("ir.model.fields.selection")
        } else if xml_id.strip_prefix("field_").is_some_and(|field| field.contains("__")) {
            Some("ir.model.fields")
        } else if xml_id
            .strip_prefix("constraint_")
            .is_some_and(|constraint| SyncOdoo::starts_with_table(session, constraint))
        {
            // of an SQL constraint (`ir.model.constraint._reflect_constraint`)
            Some("ir.model.constraint")
        } else {
            None
        }
    }

    /// Whether `name` is that of a model with its dots as `_` (`model_res_partner`, the `ir.model` record of the
    /// registry), of one created in the database (`x_...`), or of one declared under an f-string `_name` of the same
    /// literal prefix (`model_export_integer` of `f'export.{name}'`).
    fn is_model_xml_id(session: &SessionInfo, name: &str) -> bool {
        let st = session.st();
        is_manual_name(name)
            || session
                .model_mgr()
                .iter_models()
                .any(|(model, &key)| model.replace('.', "_") == name && session.model_mgr()[key].has_symbols(st))
            || st.dynamic_model_prefixes.iter().any(|(class, prefix)| {
                !class.is_expired(st)
                    && name.len() > prefix.len()
                    && name.starts_with(prefix.replace('.', "_").as_str())
            })
    }

    /// Whether `constraint` is `<table>_<name>`, with the table of a known model.
    fn starts_with_table(session: &SessionInfo, constraint: &str) -> bool {
        let is_before = |table: &str| {
            !table.is_empty()
                && constraint
                    .strip_prefix(table)
                    .and_then(|rest| rest.strip_prefix('_'))
                    .is_some_and(|name| !name.is_empty())
        };
        session.model_mgr().iter_models().any(|(name, &model)| {
            is_before(&name.replace('.', "_"))
                || session.model_mgr()[model]
                    .get_model_symbols(session.st(), None)
                    .any(|symbol| match symbol {
                        crate::core::symbols::symbol_keys::ModelSymbolKey::Class(class) => {
                            session.st()[class]._model.as_ref().is_some_and(|m| is_before(&m.table))
                        }
                        _ => false,
                    })
        })
    }

    /// `file` is validated again when the XML id `xml_id` of `module`, which it names, is no longer declared, or is.
    pub fn depend_on_xml_id(
        session: &mut SessionInfo,
        file: SourceFileKey,
        module: ModuleKey,
        xml_id: &str,
        known: bool,
    ) {
        if known {
            let st = session.st();
            let declaring: Vec<SourceFileKey> = ModuleSymbol::get_xml_id(st, module, xml_id)
                .map(|ids| ids.iter_valid(st).filter_map(|id| st.get_file(id.into())).collect())
                .unwrap_or_default();
            for declaring in declaring {
                session
                    .st_mut()
                    .add_dependency(file, declaring, BuildSteps::VALIDATION, BuildSteps::ARCH);
            }
            // created by code
            let qualified = crate::oyarn!("{}.{}", session.st()[module].dir_name, xml_id);
            for source in session.st().dynamic_xml_ids.sources_of(&qualified) {
                if let Some(giving) = SyncOdoo::symbol_of_file(session, Path::new(&source), false) {
                    session
                        .st_mut()
                        .add_dependency(file, giving, BuildSteps::VALIDATION, BuildSteps::ARCH);
                }
            }
        } else {
            let missing = MissingDataSource::XML_ID(crate::oyarn!("{}.{}", session.st()[module].dir_name, xml_id));
            let Some(not_found) = session.st_mut().not_found_data_ids_mut(file) else {
                return;
            };
            not_found.insert(missing, BuildSteps::VALIDATION);
            let main_entry = session.sync_odoo.get_main_entry();
            session.ep_mgr_mut()[main_entry].not_found_data_ids.insert(file);
        }
    }

    /// [`SyncOdoo::xml_id_is_known`] for `xml_id`, qualified or of the module of `from_file`.
    pub fn xml_id_is_known_from(session: &SessionInfo, from_file: SourceFileKey, xml_id: &str) -> bool {
        let (module, id) = match xml_id.split_once('.') {
            Some((module_name, id)) => (
                session
                    .sync_odoo
                    .modules
                    .get(module_name)
                    .and_then(|m| m.upgrade(session.st())),
                id,
            ),
            None => (session.st().find_module(from_file), xml_id),
        };
        module.is_some_and(|module| SyncOdoo::xml_id_is_known(session, module, id))
    }

    /// Whether the record `xml_id` of `module` exists once the module is installed: declared in
    /// its data, built by the registry (`generated_xml_id_model`, `model_<model>`), created by
    /// `ir.model.data._update_xmlids` in a data file, or the parent record of an `_inherits`
    /// model (`<id>_<parent_model>`, as `BaseModel._load_records` names it).
    pub fn xml_id_is_known(session: &SessionInfo, module: ModuleKey, xml_id: &str) -> bool {
        let st = session.st();
        let module_name = st[module].dir_name.clone();
        if ModuleSymbol::get_xml_id(st, module, xml_id).is_some_and(|ids| !ids.is_empty(st))
            || SyncOdoo::generated_xml_id_model(session, &module_name, xml_id).is_some()
            || xml_id
                .strip_prefix("model_")
                .is_some_and(|model| SyncOdoo::is_model_xml_id(session, model))
            || st.dynamic_xml_ids.contains(&format!("{module_name}.{xml_id}"))
        {
            return true;
        }
        // `<id>_<parent>`: a record of a model with `_inherits = {'parent.model': ...}`
        xml_id.match_indices('_').any(|(index, _)| {
            let (base, suffix) = (&xml_id[..index], &xml_id[index + 1..]);
            ModuleSymbol::get_xml_id(st, module, base).is_some_and(|ids| {
                ids.iter_valid(st).any(|id| match id {
                    XmlId::XmlRecord(record) => {
                        session.model_mgr().get_model(&st[record].model.0).is_some_and(|model| {
                            model.get_model_symbols(st, None).any(|symbol| match symbol {
                                crate::core::symbols::symbol_keys::ModelSymbolKey::Class(class) => {
                                    st[class]._model.as_ref().is_some_and(|m| {
                                        m.inherits.iter().any(|(parent, _)| parent.replace('.', "_") == suffix)
                                    })
                                }
                                _ => false,
                            })
                        })
                    }
                    _ => false,
                })
            })
        })
    }

    /// Xml ids matching a qualified prefix (`module.id` or a partial module name), as (module, local id, in deps).
    pub fn get_xml_ids_by_prefix(session: &SessionInfo, from_file: SourceFileKey, prefix: &str, model_filter: Option<&OYarn>) -> Vec<(ModuleKey, OYarn, bool)> {
        // a qualified prefix names its module, a bare one is a module name still being typed
        let (module_prefix, id_prefix) = match prefix.split_once('.') {
            Some((module_prefix, id_prefix)) => (module_prefix, Some(id_prefix)),
            None => (prefix, None),
        };
        let mut results = vec![];
        for (module_key, in_deps) in SyncOdoo::get_visible_modules(session, from_file, |module| match id_prefix {
            Some(_) => module.dir_name == module_prefix,
            None => module.dir_name.starts_with(module_prefix),
        }) {
            for (local_id, xml_ids) in session.st()[module_key].xml_ids.iter().filter(|(local_id, _)| local_id.starts_with(id_prefix.unwrap_or(""))) {
                if xml_ids.iter_valid(session.st()).any(|xml_id| match model_filter {
                    None => true,
                    // a menu, a template and a model are records of these models too
                    Some(model) => match xml_id {
                        XmlId::XmlRecord(record_key) => session.st()[record_key].model.0 == *model,
                        XmlId::XmlMenuItem(_) => model.as_str() == "ir.ui.menu",
                        XmlId::XmlTemplate(_) => model.as_str() == "ir.ui.view",
                        XmlId::PythonClass(_) => model.as_str() == "ir.model",
                        XmlId::XmlAsset(_) | XmlId::XmlDelete(_) => false,
                    },
                }) {
                    results.push((module_key, local_id.clone(), in_deps));
                }
            }
        }
        results
    }

    /// Modules passing `filter`, as (module, in deps of the module of `from_file`), for a main entry file only.
    pub fn get_visible_modules(session: &SessionInfo, from_file: SourceFileKey, filter: impl Fn(&ModuleSymbol) -> bool) -> Vec<(ModuleKey, bool)> {
        if !session.ep_mgr()[session.st().get_entry(from_file)].is_main() {
            return vec![];
        }
        let Some(current_module) = session.st().find_module(from_file) else {
            return vec![];
        };
        session.sync_odoo.modules.values()
            .filter_map(|module_wk| module_wk.upgrade(session.st()))
            .filter(|&module_key| filter(&session.st()[module_key]))
            .map(|module_key| (module_key, ModuleSymbol::is_in_deps(session.st(), current_module, &session.st()[module_key].dir_name)))
            .collect()
    }

    /// Whether an xml id points to a res.groups record, a `groups` list accepting no other model.
    pub fn is_group_xml_id(
        session: &mut SessionInfo,
        from_file: SourceFileKey,
        group: &str,
        range: TextRange,
        diagnostics: &mut Vec<Diag>,
    ) -> bool {
        let xml_ids = SyncOdoo::get_xml_ids(session, from_file, group, range, diagnostics);
        xml_ids.iter_valid(session.st()).any(|xml_id|
            matches!(xml_id, XmlId::XmlRecord(record_key) if session.st()[record_key].model.0 == "res.groups"))
    }

    pub fn get_ts_dict(&mut self) -> Wk<SymbolKey> {
        if self.typeshed_weak_cache.dict.is_expired(&self.symbol_table) {
            self.typeshed_weak_cache.dict = self.get_symbol("", (&["builtins"], &["dict"]), u32::MAX).last().copied().unwrap().into();
        }
        self.typeshed_weak_cache.dict
    }

    pub fn get_ts_tuple(&mut self) -> Wk<SymbolKey> {
        if self.typeshed_weak_cache.tuple.is_expired(&self.symbol_table) {
            self.typeshed_weak_cache.tuple = self.get_symbol("", (&["builtins"], &["tuple"]), u32::MAX).last().copied().unwrap().into();
        }
        self.typeshed_weak_cache.tuple
    }

    pub fn get_ts_set(&mut self) -> Wk<SymbolKey> {
        if self.typeshed_weak_cache.set.is_expired(&self.symbol_table) {
            self.typeshed_weak_cache.set = self.get_symbol("", (&["builtins"], &["set"]), u32::MAX).last().copied().unwrap().into();
        }
        self.typeshed_weak_cache.set
    }

    pub fn get_ts_list(&mut self) -> Wk<SymbolKey> {
        if self.typeshed_weak_cache.list.is_expired(&self.symbol_table) {
            self.typeshed_weak_cache.list = self.get_symbol("", (&["builtins"], &["list"]), u32::MAX).last().copied().unwrap().into();
        }
        self.typeshed_weak_cache.list
    }

    pub fn get_ts_string(&mut self) -> Wk<SymbolKey> {
        if self.typeshed_weak_cache.string.is_expired(&self.symbol_table) {
            self.typeshed_weak_cache.string = self.get_symbol("", (&["builtins"], &["str"]), u32::MAX).last().copied().unwrap().into();
        }
        self.typeshed_weak_cache.string
    }

    pub fn get_ts_boolean(&mut self) -> Wk<SymbolKey> {
        if self.typeshed_weak_cache.boolean.is_expired(&self.symbol_table) {
            self.typeshed_weak_cache.boolean = self.get_symbol("", (&["builtins"], &["bool"]), u32::MAX).last().copied().unwrap().into();
        }
        self.typeshed_weak_cache.boolean
    }

    pub fn get_ts_int(&mut self) -> Wk<SymbolKey> {
        if self.typeshed_weak_cache.int.is_expired(&self.symbol_table) {
            self.typeshed_weak_cache.int = self.get_symbol("", (&["builtins"], &["int"]), u32::MAX).last().copied().unwrap().into();
        }
        self.typeshed_weak_cache.int
    }

    pub fn get_ts_float(&mut self) -> Wk<SymbolKey> {
        if self.typeshed_weak_cache.float.is_expired(&self.symbol_table) {
            self.typeshed_weak_cache.float = self.get_symbol("", (&["builtins"], &["float"]), u32::MAX).last().copied().unwrap().into();
        }
        self.typeshed_weak_cache.float
    }

    pub fn get_ts_complex(&mut self) -> Wk<SymbolKey> {
        if self.typeshed_weak_cache.complex.is_expired(&self.symbol_table) {
            self.typeshed_weak_cache.complex = self.get_symbol("", (&["builtins"], &["complex"]), u32::MAX).last().copied().unwrap().into();
        }
        self.typeshed_weak_cache.complex
    }

    pub fn get_ts_ellipsis(&mut self) -> Wk<SymbolKey> {
        if self.typeshed_weak_cache.ellipsis.is_expired(&self.symbol_table) {
            self.typeshed_weak_cache.ellipsis = self.get_symbol("", (&["builtins"], &["Ellipsis"]), u32::MAX).last().copied().unwrap().into();
        }
        self.typeshed_weak_cache.ellipsis
    }

    pub fn get_ts_bytes(&mut self) -> Wk<SymbolKey> {
        if self.typeshed_weak_cache.bytes.is_expired(&self.symbol_table) {
            self.typeshed_weak_cache.bytes = self.get_symbol("", (&["builtins"], &["bytes"]), u32::MAX).last().copied().unwrap().into();
        }
        self.typeshed_weak_cache.bytes
    }

    pub fn get_ts_object(&mut self) -> Wk<SymbolKey> {
        if self.typeshed_weak_cache.object.is_expired(&self.symbol_table) {
            self.typeshed_weak_cache.object = self.get_symbol("", (&["builtins"], &["object"]), u32::MAX).last().copied().unwrap().into();
        }
        self.typeshed_weak_cache.object
    }

    /// Add a language code from a source of res_lang records.
    pub fn add_language(session: &mut SessionInfo, lang_code: &str, source_file: SourceFileKey) {
        let languages = session.sync_odoo.languages_by_source
            .entry(source_file)
            .or_default();
        languages.extend(expand_language_code(lang_code));
        SyncOdoo::revalidate_language_dependents(session);
    }

    /// Remove a source of res_lang records from the language registry.
    pub fn remove_language_source(session: &mut SessionInfo, source_file: SourceFileKey) {
        if session.sync_odoo.languages_by_source.remove(&source_file).is_some() {
            SyncOdoo::revalidate_language_dependents(session);
        }
    }

    /// Check if a language code exists and register the dependent symbol.
    pub fn check_language_and_track(&mut self, lang: &str, dependent: SymbolKey) -> bool {
        self.language_dependents.insert(dependent);
        self.languages_by_source.iter_valid_values(&self.symbol_table).any(|langs| langs.contains(lang))
            || self.config.additional_languages().contains(lang)
    }

    /// For testing purposes only. Use `check_language_and_track` for actual
    /// language checks.
    pub fn _get_languages(&mut self) -> HashSet<String> {
        self.languages_by_source
            .iter_valid_values(&self.symbol_table)
            .flat_map(|langs| langs.iter().cloned())
            .chain(self.config.additional_languages().iter().cloned())
            .collect()
    }

    /// Register a JS file with an import diagnostic, see [`Self::revalidate_js_import_dependents`].
    pub fn add_js_import_dependent(&mut self, js_file: SymbolKey) {
        self.js_import_dependents.insert(js_file);
    }

    /// Ask the client to watch the lint configs of a name it does not watch yet (the `js_lint_config` file, an
    /// `extends`). Not while something is built: it waits for the answer.
    pub(crate) fn watch_lint_configs(session: &mut SessionInfo) {
        let dynamic = session
            .sync_odoo
            .capabilities
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.did_change_watched_files.as_ref())
            .is_some_and(|watched| watched.dynamic_registration == Some(true));
        if !dynamic {
            return;
        }
        let files: Vec<String> = session
            .sync_odoo
            .js_lint
            .take_unwatched()
            .iter()
            .map(|file| file.sanitize())
            .collect();
        if files.is_empty() {
            return;
        }
        let options = DidChangeWatchedFilesRegistrationOptions {
            watchers: files
                .iter()
                .map(|file| FileSystemWatcher {
                    glob_pattern: GlobPattern::String(file.clone()),
                    kind: None,
                })
                .collect(),
        };
        let registration = Registration {
            id: format!("workspace/didChangeWatchedFiles/{}", files[0]),
            method: "workspace/didChangeWatchedFiles".to_string(),
            register_options: serde_json::to_value(options).ok(),
        };
        let _ = session.send_request::<RegistrationParams, ()>(
            RegisterCapability::METHOD,
            RegistrationParams {
                registrations: vec![registration],
            },
        );
    }

    /// The JS file `importer` imports names of the file `target`, which exports `exports` (hashed).
    pub(crate) fn add_js_import_target(&mut self, target: &str, exports: u64, importer: SymbolKey) {
        let entry = self
            .js_import_targets
            .entry(target.to_string())
            .or_insert_with(|| (exports, WeakSet::new()));
        entry.1.insert(importer);
    }

    /// The exports of the JS file `path` are `exports` (hashed): the files that import it are validated again when
    /// they changed.
    pub(crate) fn update_js_exports(session: &mut SessionInfo, path: &str, exports: u64) {
        let Some((known, _)) = session.sync_odoo.js_import_targets.get_mut(path) else {
            return;
        };
        if std::mem::replace(known, exports) != exports {
            SyncOdoo::revalidate_js_importers(session, |target| target == path);
        }
    }

    /// The files that import a JS file `matches` tells are validated again.
    fn revalidate_js_importers(session: &mut SessionInfo, matches: impl Fn(&str) -> bool) {
        let importers: Vec<SymbolKey> = session
            .sync_odoo
            .js_import_targets
            .iter()
            .filter(|(target, _)| matches(target))
            .flat_map(|(_, (_, importers))| {
                importers
                    .iter_valid(&session.sync_odoo.symbol_table)
                    .collect::<Vec<_>>()
            })
            .collect();
        for importer in importers
            .into_iter()
            .filter_map(|importer| importer.as_source_file_key())
        {
            SymbolTable::invalidate(session, importer, BuildSteps::VALIDATION);
        }
    }

    /// The files or directories `paths` appeared or went away: the JS files with an import diagnostic, and those that
    /// import what went away, are validated again; the XML ids of the files the code loads itself are read again.
    fn revalidate_uses_of_paths(session: &mut SessionInfo, paths: &[String]) {
        for path in paths.iter().filter(|path| !Path::new(path).exists()) {
            session.st_mut().dynamic_xml_ids.forget(path);
        }
        for path in paths
            .iter()
            .filter(|path| path.ends_with(".xml") || path.ends_with(".csv"))
        {
            DynamicXmlIds::loaded_file_changed(session, path);
        }
        // a directory, of any content
        if !paths.iter().any(|path| {
            matches!(
                Path::new(path).extension().and_then(|ext| ext.to_str()),
                Some("js" | "ts") | None
            )
        }) {
            return;
        }
        session.sync_odoo.js_defined = Default::default();
        SyncOdoo::revalidate_js_importers(session, |target| {
            paths.iter().any(|path| {
                target
                    .strip_prefix(path.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
        });
        SyncOdoo::revalidate_js_import_dependents(session);
    }

    /// A JS file changed, appeared or went away: the files with an import diagnostic are
    /// validated again, as the missing file or name may be there now.
    pub(crate) fn revalidate_js_import_dependents(session: &mut SessionInfo) {
        let to_revalidate = session
            .sync_odoo
            .js_import_dependents
            .drain_valid(&session.sync_odoo.symbol_table);
        for sym in to_revalidate {
            if let Some(source_file) = sym.as_source_file_key() {
                SymbolTable::invalidate(session, source_file, BuildSteps::VALIDATION);
            }
        }
    }

    /// The registrations changed (F-4): the files validated against a key whose answer changed are validated again.
    pub(crate) fn revalidate_key_users(session: &mut SessionInfo) {
        let mut users = std::mem::take(&mut session.sync_odoo.key_users);
        let changed = users.changed(session);
        session.sync_odoo.key_users = users;
        for sym in changed {
            if let Some(source_file) = sym.as_source_file_key() {
                SymbolTable::invalidate(session, source_file, BuildSteps::VALIDATION);
            }
        }
    }

    /// A JS file that the checks of the templates read changed (G-5): the files validated against it are validated again.
    pub(crate) fn revalidate_component_users(session: &mut SessionInfo) {
        let mut users = std::mem::take(&mut session.sync_odoo.component_users);
        let changed = users.changed(session);
        session.sync_odoo.component_users = users;
        for sym in changed {
            if let Some(source_file) = sym.as_source_file_key() {
                SymbolTable::invalidate(session, source_file, BuildSteps::VALIDATION);
            }
        }
    }

    /// Schedule revalidation for all language-dependent symbols.
    pub(crate) fn revalidate_language_dependents(session: &mut SessionInfo) {
        let to_revalidate = session.sync_odoo.language_dependents.drain_valid(&session.sync_odoo.symbol_table);
        for sym in to_revalidate {
            SymbolTable::invalidate(session, sym.as_source_file_key().unwrap(), BuildSteps::VALIDATION);
        }
    }

    /// Cached version of `is_file_cs` that uses the import cache if available.
    /// Avoids multiple stat syscalls for the same file during a rebuild.
    pub fn is_file_cs(&mut self, path: &str) -> bool {
        let Some(cache) = self.import_cache.as_mut().map(|c| &mut c.is_file_cs) else {
            return is_file_cs(path);
        };
        *cache.entry(path.to_string()).or_insert_with(|| is_file_cs(path))
    }

    /// Cached version of `is_dir_cs` that uses the import cache if available.
    /// Avoids multiple stat syscalls for the same dir during a rebuild.
    pub fn is_dir_cs(&mut self, path: &str) -> bool {
        let Some(cache) = self.import_cache.as_mut().map(|c| &mut c.is_dir_cs) else {
            return is_dir_cs(path);
        };
        *cache.entry(path.to_string()).or_insert_with(|| is_dir_cs(path))
    }

    /// Take the prepared payload (Python AST or XML/CSV data file) for
    /// `sanitized_path`, if a [`crate::core::pre_parser`] worker produced one
    /// ahead of the build.
    pub fn take_preloaded(session: &SessionInfo, sanitized_path: &str) -> Option<PreloadedFile> {
        session.sync_odoo.pre_parse_cache.as_ref()?.take(sanitized_path)
    }

    pub fn pre_parse_cache(&self) -> Option<&Arc<PreParseCache>> {
        self.pre_parse_cache.as_ref()
    }
}

#[derive(Debug)]
pub struct Odoo {}

impl Odoo {

    pub fn read_selected_configuration(session: &mut SessionInfo) -> Result<Option<String>, String> {
        let configuration_item = ConfigurationItem {
            scope_uri: None,
            section: Some("Odoo".to_string()),
        };
        let config_params = ConfigurationParams {
            items: vec![configuration_item],
        };
        let config = match session.send_request::<ConfigurationParams, Vec<serde_json::Value>>(WorkspaceConfiguration::METHOD, config_params) {
            Ok(Some(config)) => config,
            // the client knows no configuration: the default one
            Ok(None) => return Ok(None),
            Err(crate::server::ServerError::ResponseError(_) | crate::server::ServerError::Serialization(_)) => {
                warn!("The configuration of the client cannot be read: the default one is used");
                return Ok(None);
            }
            Err(_) => {
                return Err(S!("Unable to get configuration from client, client not available"));
            }
        };
        let value = config
            .first()
            .and_then(|c| c.as_object())
            .and_then(|c| c.get("selectedProfile"))
            .and_then(|v| v.as_str())
            .map(|v| v.to_string());
        Ok(value)
    }

    pub fn send_all_configurations(session: &mut SessionInfo) {
        if let Some(ref config_file) = session.sync_odoo.config_file {
            let mut configs_map = serde_json::Map::new();
            for entry in config_file.entries() {
                let html = crate::core::config::ConfigView::single(entry.clone()).to_html_string();
                configs_map.insert(entry.name.clone(), serde_json::Value::String(html));
            }

            configs_map.insert(
                "__all__".to_string(),
                serde_json::Value::String(config_file.to_html_string())
            );
            // Send the HTML map, the config file as JSON, and the rejected values (diagnostics).
            let payload = serde_json::json!({
                "html": serde_json::Value::Object(configs_map),
                "configFile": config_file,
                "diagnostics": config_file.diagnostic_messages(),
            });
            session.send_notification(
                OdooNotification::SetConfiguration,
                payload
            );
        }
    }

    pub fn init(session: &mut SessionInfo) {
        let start = std::time::Instant::now();
        // the configuration and the Python environment may list the changes of a container
        crate::core::python_env::new_start();
        session.log_message(MessageType::LOG, String::from("Building new Odoo knowledge database"));
        let config = get_configuration(session);
        if let Ok((_, config_file)) = &config {
            session.sync_odoo.config_file = Some(config_file.clone());
            Odoo::send_all_configurations(session);
        }
        let maybe_selected_config = match Odoo::read_selected_configuration(session){
            Ok(config) => config,
            Err(e) => {
                session.show_message(MessageType::ERROR, format!("Unable to read selected configuration: {}  \n\nPlease select a correct profile or fix the issues in the config", e));
                error!(e);
                return;
            }
        };
        let selected_config = match session.sync_odoo.selected_config {
            Some(ref current) => {
                current.clone()
            },
            None => {
                // If no configuration selected by cli arguments, we try to get it from client, if not found we use default
                let selected_config = match maybe_selected_config {
                    None => DEFAULT_PROFILE_NAME.to_string(),
                    Some(c) if c.is_empty() => DEFAULT_PROFILE_NAME.to_string(),
                    Some(config) => config,
                };
                info!("Selected config profile from client : ({})", selected_config);
                selected_config
            }
        };
        info!("Selected config profile ({})", selected_config);
        session.sync_odoo.selected_config = Some(selected_config.clone());
        if selected_config == DISABLED_PROFILE_NAME {
            info!("OdooLS is disabled. Exiting...");
            return;
        }
        let config = config.and_then(|(ce, _)|{
            ce.get(&selected_config).cloned().ok_or(format!("Unable to find selected configuration \"{}\"", selected_config))
        });
        match config {
            Ok(config) => {
                if config.is_abstract() {
                    session.show_message(MessageType::ERROR, format!("Selected configuration ({}) is abstract. Please select a valid configuration and restart.", config.name));
                    return;
                }
                session.update_delay_thread_delay_duration(config.auto_refresh_delay());
                Odoo::show_rejected_configuration(session, &selected_config);
                SyncOdoo::init(session, config);
                session.log_message(MessageType::LOG, format!("End building database in {} seconds. {} detected modules.",
                    (std::time::Instant::now() - start).as_secs(),
                    session.sync_odoo.modules.len()))
            },
            Err(e) => {
                session.show_message(MessageType::ERROR, format!("Unable to load config: {}  \n\nPlease select a correct profile or fix the issues in the config", e));
                // The popup is transient; also record it as a persistent diagnostic so
                // it stays visible in the status bar/tooltip until the config is fixed.
                session.send_config_diagnostic(ConfigDiagnosticAction::EXTEND, &[
                    ConfigDiagnosticMessage {
                        level: ConfigDiagnosticMessageLevel::ERROR,
                        message: format!("Unable to load config: {e}"),
                    }
                ]);
                error!(e);
            }
        }
    }

    /// The values of the selected profile that were rejected and left nothing in use (an
    /// `odoo_path` that is no Odoo): shown to the user. `$Odoo/setConfiguration` carries them
    /// too, but only for the clients that know this notification.
    fn show_rejected_configuration(session: &mut SessionInfo, selected_config: &str) {
        let Some(config_file) = session.sync_odoo.config_file.as_ref() else { return };
        let errors: Vec<String> = config_file.diagnostic_messages().into_iter()
            .filter(|message| message["profile"] == selected_config && message["level"] == 2)
            .filter_map(|message| message["message"].as_str().map(str::to_string))
            .collect();
        for error in errors {
            session.notify_user(MessageType::ERROR, format!("OdooLS: {error}"));
        }
    }

    pub fn register_capabilities(session: &mut SessionInfo) {
        // Only register what the client opted in to via `dynamicRegistration` (LSP spec).
        let capabilities = &session.sync_odoo.capabilities;
        let workspace_capabilities = capabilities.workspace.as_ref();
        let watched_files_dynamic = workspace_capabilities
            .and_then(|workspace| workspace.did_change_watched_files.as_ref())
            .and_then(|watched_files| watched_files.dynamic_registration)
            .unwrap_or(false);
        let configuration_dynamic = workspace_capabilities
            .and_then(|workspace| workspace.did_change_configuration.as_ref())
            .and_then(|configuration| configuration.dynamic_registration)
            .unwrap_or(false);
        let synchronization_dynamic = capabilities.text_document.as_ref()
            .and_then(|text_document| text_document.synchronization.as_ref())
            .and_then(|synchronization| synchronization.dynamic_registration)
            .unwrap_or(false);
        let mut registrations = vec![];
        if watched_files_dynamic {
            let options = DidChangeWatchedFilesRegistrationOptions {
                watchers: watched_file_watchers(),
            };
            registrations.push(Registration {
                id: "workspace/didChangeWatchedFiles".to_string(),
                method: "workspace/didChangeWatchedFiles".to_string(),
                register_options: Some(serde_json::to_value(options).unwrap()),
            });
        } else {
            warn!("Client does not support dynamic registration of workspace/didChangeWatchedFiles: files changed outside of the client will not be detected");
        }
        if configuration_dynamic {
            registrations.push(Registration {
                id: "workspace/didChangeConfiguration".to_string(),
                method: "workspace/didChangeConfiguration".to_string(),
                register_options: None,
            });
        }
        if synchronization_dynamic {
            let text_document_change_registration_options = TextDocumentChangeRegistrationOptions {
                document_selector: None,
                sync_kind: TextDocumentSyncKind::INCREMENTAL
            };
            registrations.push(Registration {
                id: "textDocument/didOpen".to_string(),
                method: "textDocument/didOpen".to_string(),
                register_options: None,
            });
            registrations.push(Registration {
                id: "textDocument/didChange".to_string(),
                method: "textDocument/didChange".to_string(),
                register_options: Some(serde_json::to_value(text_document_change_registration_options).unwrap()),
            });
            registrations.push(Registration {
                id: "textDocument/didClose".to_string(),
                method: "textDocument/didClose".to_string(),
                register_options: None,
            });
        }
        registrations.extend(crate::features::lsp_requests::formatting_registrations(capabilities));
        if registrations.is_empty() {
            info!("Client does not support dynamic registration, relying on static capabilities");
            return;
        }
        let params = RegistrationParams{
            registrations
        };
        let result = session.send_request::<RegistrationParams, ()>(RegisterCapability::METHOD, params);
        if let Err(e) = result {
            // The client may still reject the registration. Static capabilities from the
            // initialize response still apply, so keep running.
            warn!("Capabilities registration went wrong: {:?}", e);
            return;
        }
        info!("Registered Capabilities");
    }

    pub fn handle_hover(session: &mut SessionInfo, params: HoverParams) -> Result<Option<Hover>, ResponseError> {
        if session.sync_odoo.state_init == InitState::NOT_READY {
            return Ok(None);
        }
        session.log_message(MessageType::INFO, format!("Hover requested on {} at {} - {}",
            *params.text_document_position_params.text_document.uri,
            params.text_document_position_params.position.line,
            params.text_document_position_params.position.character));
        let path = match params.text_document_position_params.text_document.uri.scheme().map(|scheme| scheme.to_lowercase()) {
            Some(schema) if schema == "file" => {
                let uri = params.text_document_position_params.text_document.uri.to_string();
                if [".py", ".pyi", ".xml", ".csv", ".js", ".ts"].iter().all(|ext| !uri.ends_with(ext)) {
                    return Ok(None);
                }
                match params.text_document_position_params.text_document.uri.to_file_path(){
                    Ok(path) => path.sanitize(),
                    Err(error) => return Err(
                        ResponseError {
                            code: ErrorCode::InvalidParams as i32,
                            message: format!("Invalid file URI: {}: {}", *params.text_document_position_params.text_document.uri, error),
                            data: None,
                        }
                    ),
                }
            },
            Some(schema) if schema == "untitled" => params.text_document_position_params.text_document.uri.to_string(),
            _ => return Ok(None),
        };
        let file_path_buf = Path::new(&path);
        if let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(session, file_path_buf) {
            if SyncOdoo::is_non_main_manifest_file(session.st(), session.ep_mgr(), file_symbol, file_path_buf) {
                //If the file is not in main entry, and is a manifest file, we skip it
                return Ok(None);
            }
            let file_info = session.file_mgr().get_file_info(&path);
            if let Some(file_info) = file_info {
                if !session.file_mgr()[file_info].file_info_ast.ast.is_built() {
                    FileInfo::prepare_ast(session, file_info);
                }
                let file_mgr = session.file_mgr();
                let ast_kind = file_mgr[file_info].file_info_ast.ast.kind();
                match ast_kind {
                    AstKind::Pending => return Ok(None),
                    AstKind::PythonAst => {
                        return Ok(HoverFeature::hover_python(session, file_symbol, file_info, params.text_document_position_params.position.line, params.text_document_position_params.position.character));
                    },
                    AstKind::XmlAst => {
                        let Position { line, character } = params.text_document_position_params.position;
                        // OWL-template JS expressions first; everything else → XML hover.
                        // @todo: check if not breaking python-related hover
                        if let Some(hover) = crate::features::registry_keys::hover_xml(session, file_info, line, character) {
                            return Ok(Some(hover));
                        }
                        if let Some(hover) = owl_virtual::hover_xml_owl(session, file_info, line, character) {
                            return Ok(Some(hover));
                        }
                        return Ok(HoverFeature::hover_xml(session, file_symbol, file_info, line, character));
                    },
                    AstKind::CsvAst => {
                        return Ok(HoverFeature::hover_csv(session, file_symbol, file_info, params.text_document_position_params.position.line, params.text_document_position_params.position.character));
                    },
                    AstKind::JsAst => {
                        let uri = file_mgr[file_info].uri.clone();
                        return Ok(HoverFeature::hover_js(session, &uri, params.text_document_position_params.position.line, params.text_document_position_params.position.character));
                    },
                    AstKind::PoAst => return Ok(None),
                }
            }
        }
        Ok(None)
    }

    /// The semantic tokens of the whole file, remembered with an id for a later delta request
    /// (`features::semantic_tokens_delta`).
    pub fn handle_semantic_tokens(session: &mut SessionInfo, params: SemanticTokensParams) -> Result<Option<SemanticTokensResult>, ResponseError> {
        let uri = params.text_document.uri.clone();
        Ok(match Self::semantic_tokens(session, params)? {
            Some(SemanticTokensResult::Tokens(tokens)) => Some(SemanticTokensResult::Tokens(
                crate::features::semantic_tokens_delta::SemanticTokensDeltaFeature::remember(&uri, tokens),
            )),
            other => other,
        })
    }

    pub fn semantic_tokens(
        session: &mut SessionInfo,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>, ResponseError> {
        if session.sync_odoo.state_init == InitState::NOT_READY {
            return Ok(None);
        }
        let path = match params.text_document.uri.scheme().map(|scheme| scheme.to_lowercase()) {
            Some(schema) if schema == "file" => {
                let uri = params.text_document.uri.as_str();
                if [".py", ".js", ".ts", ".xml"].iter().all(|&ext| !uri.ends_with(ext) ) {
                    return Ok(None);
                }
                match params.text_document.uri.to_file_path() {
                    Ok(path) => path.sanitize(),
                    Err(_) => return Err(
                        ResponseError {
                            code: ErrorCode::InvalidParams as i32,
                            message: format!("Invalid file URI: {}", uri),
                            data: None,
                        }
                    ),
                }
            },
            _ => return Ok(None),
        };
        let file_path_buf = PathBuf::from(path.clone());
        if let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(session, &file_path_buf) {
            let file_info = session.file_mgr().get_file_info(&path);
            if let Some(file_info) = file_info {
                if !session.file_mgr()[file_info].file_info_ast.ast.is_built() {
                    FileInfo::prepare_ast(session, file_info);
                }
                let file_mgr = session.file_mgr();
                let ast_kind = file_mgr[file_info].file_info_ast.ast.kind();
                match ast_kind {
                    AstKind::PythonAst => {
                        if session.sync_odoo.config.is_semantic_tokens_python_disabled() {
                            return Ok(None);
                        }
                        let tokens = SemanticTokensFeature::tokens_python(session, file_symbol, file_info);
                        return Ok(Some(SemanticTokensResult::Tokens(tokens)));
                    },
                    AstKind::JsAst => {
                        if session.sync_odoo.config.is_semantic_tokens_javascript_disabled() {
                            return Ok(None);
                        }
                        let uri = file_mgr[file_info].uri.clone();
                        let tokens = SemanticTokensFeature::tokens_javascript(session, &uri, file_info);
                        return Ok(Some(SemanticTokensResult::Tokens(tokens)));
                    },
                    AstKind::XmlAst => {
                        if session.sync_odoo.config.is_semantic_tokens_xml_disabled() {
                            return Ok(None);
                        }
                        if let Some(tokens) = owl_virtual::semantic_tokens_xml(session, file_info) {
                            return Ok(Some(SemanticTokensResult::Tokens(tokens)));
                        }
                    },
                    _ => {}
                }
            }
        }
        Ok(None)
    }

    pub fn handle_goto_definition(session: &mut SessionInfo, params: GotoDefinitionParams) -> Result<Option<GotoDefinitionResponse>, ResponseError> {
        Odoo::handle_gotos(session, params, false)
    }

    pub fn handle_goto_declaration(session: &mut SessionInfo, params: GotoDefinitionParams) -> Result<Option<GotoDeclarationResponse>, ResponseError> {
        Odoo::handle_gotos(session, params, true)
    }

    /// [`SyncOdoo::get_symbol_of_opened_file`], else the module whose code loads the file, a data file of no manifest.
    fn get_symbol_or_loader(session: &mut SessionInfo, path: &str) -> Option<SourceFileKey> {
        SyncOdoo::get_symbol_of_opened_file(session, Path::new(path)).or_else(|| DynamicXmlIds::loader(session, path))
    }

    fn handle_gotos(session: &mut SessionInfo, params: GotoDefinitionParams, is_declaration: bool) -> Result<Option<GotoDeclarationResponse>, ResponseError> {
        if session.sync_odoo.state_init == InitState::NOT_READY {
            return Ok(None);
        }
        session.log_message(MessageType::INFO, format!("{} requested on {} at {} - {}",
            match is_declaration {
                false => "GoToDefinition",
                true => "GoToDeclaration"
            },
            *params.text_document_position_params.text_document.uri,
            params.text_document_position_params.position.line,
            params.text_document_position_params.position.character));
        let path = match params.text_document_position_params.text_document.uri.scheme().map(|scheme| scheme.to_lowercase()) {
            Some(schema) if schema == "file" => {
                let uri = params.text_document_position_params.text_document.uri.to_string();
                let is_po = Path::new(&uri).extension().and_then(|ext| ext.to_str()).is_some_and(Odoo::is_po_extension);
                if !is_po && [".py", ".pyi", ".xml", ".csv", ".js", ".ts"].iter().all(|ext| !uri.ends_with(ext)) {
                    return Ok(None);
                }
                match params.text_document_position_params.text_document.uri.to_file_path(){
                    Ok(path) => path.sanitize(),
                    Err(error) => return Err(
                        ResponseError {
                            code: ErrorCode::InvalidParams as i32,
                            message: format!("Invalid file URI: {}: {}", *params.text_document_position_params.text_document.uri, error),
                            data: None,
                        }
                    ),
                }
            },
            Some(schema) if schema == "untitled" => params.text_document_position_params.text_document.uri.to_string(),
            _ => return Ok(None),
        };
        if Path::new(&path).extension().and_then(|ext| ext.to_str()).is_some_and(Odoo::is_po_extension) {
            let file_info = match session.file_mgr().get_file_info(&path) {
                Some(info) if session.file_mgr()[info].opened => info,
                // no watcher tells of a change of a catalogue on the disk: one that is not opened is read again
                _ => FileMgr::update_file_info(session, &path, None, Some(-100), true).1,
            };
            if !session.file_mgr()[file_info].file_info_ast.ast.is_built() {
                FileInfo::prepare_ast(session, file_info);
            }
            return Ok(crate::features::po_navigation::PoNavigation::definition(
                session,
                file_info,
                params.text_document_position_params.position.line,
                params.text_document_position_params.position.character,
            ));
        }
        let file_path_buf = Path::new(&path);
        if let Some(file_symbol) = Odoo::get_symbol_or_loader(session, &path) {
            if SyncOdoo::is_non_main_manifest_file(session.st(), session.ep_mgr(), file_symbol, file_path_buf) {
                //If the file is not in main entry, and is a manifest file, we skip it
                return Ok(None);
            }
            let file_info = session.file_mgr().get_file_info(&path);
            if let Some(file_info) = file_info {
                if !session.file_mgr()[file_info].file_info_ast.ast.is_built() {
                    FileInfo::prepare_ast(session, file_info);
                }
                return match is_declaration {
                    false => {
                        Ok(DefinitionFeature::get_location(session, file_symbol, file_info,
                            params.text_document_position_params.position.line,
                            params.text_document_position_params.position.character))
                    },
                    true => {
                        Ok(DeclarationFeature::get_location(session, file_symbol, file_info,
                            params.text_document_position_params.position.line,
                            params.text_document_position_params.position.character))
                    }
                }
            }
        }
        Ok(None)
    }

    /// Find References, with the safe points of its loading, rebuild and visit enabled: a request
    /// that stops at one is answered with `RequestCancelled` or `ContentModified`.
    pub fn handle_references(session: &mut SessionInfo, params: ReferenceParams) -> Result<Option<Vec<Location>>, ResponseError> {
        session.sync_odoo.request_yield = Some(RequestYield::References);
        let locations = Odoo::handle_references_impl(session, params);
        session.sync_odoo.request_yield = None;
        let abort = session.sync_odoo.request_abort.take();
        match abort {
            Some(RequestAbort::ContentModified) => Err(ResponseError {
                code: ErrorCode::ContentModified as i32,
                message: S!("the documents changed during the request"),
                data: None,
            }),
            _ if abort.is_some() || session.sync_odoo.is_request_cancelled() => Err(ResponseError {
                code: ErrorCode::RequestCanceled as i32,
                message: S!("request cancelled"),
                data: None,
            }),
            _ => locations,
        }
    }

    fn handle_references_impl(session: &mut SessionInfo, params: ReferenceParams) -> Result<Option<Vec<Location>>, ResponseError> {
        if session.sync_odoo.state_init == InitState::NOT_READY {
            return Ok(None);
        }
        session.log_message(MessageType::INFO, format!("References requested on {} at {} - {}",
            *params.text_document_position.text_document.uri,
            params.text_document_position.position.line,
            params.text_document_position.position.character));
        let uri = params.text_document_position.text_document.uri.to_string();
        let path = FileMgr::uri2pathname(uri.as_str());
        let file_path = Path::new(&path);
        if [".py", ".pyi", ".xml", ".csv", ".js", ".ts"].iter().any(|ext| uri.ends_with(ext))
            && let Some(file_symbol) = Odoo::get_symbol_or_loader(session, &path)
        {
            if SyncOdoo::is_non_main_manifest_file(session.st(), session.ep_mgr(), file_symbol, file_path) {
                //If the file is not in main entry, and is a manifest file, we skip it
                return Ok(None);
            }
            let file_mgr = session.file_mgr();
            let file_info = file_mgr.get_file_info(&path);
            if let Some(file_info) = file_info {
                if !file_mgr[file_info].file_info_ast.ast.is_built() {
                    FileInfo::prepare_ast(session, file_info);
                }
                // the references request evicts against a larger AST budget (B3); restored after the call
                let normal_factor = FileMgr::set_ast_budget_factor(session, FileMgr::REFERENCES_AST_BUDGET_FACTOR);
                let located = ReferenceFeature::get_references(session, file_symbol, file_info, params.text_document_position.position.line, params.text_document_position.position.character);
                FileMgr::set_ast_budget_factor(session, normal_factor);
                return Ok(located);
            }
        }
        Ok(None)
    }

    pub fn handle_autocomplete(session: &mut SessionInfo ,params: CompletionParams) -> Result<Option<CompletionResponse>, ResponseError> {
        if session.sync_odoo.state_init == InitState::NOT_READY {
            return Ok(None);
        }
        session.log_message(MessageType::INFO, format!("Completion requested at {}:{}-{}",
            params.text_document_position.text_document.uri.as_str(),
            params.text_document_position.position.line,
            params.text_document_position.position.character
            ));
        let (schema, path) = match params.text_document_position.text_document.uri.scheme().map(|scheme| scheme.to_lowercase()) {
            Some(schema) if schema == "file" => {
                let uri = params.text_document_position.text_document.uri.to_string();
                if [".py", ".pyi", ".xml", ".csv", ".js", ".ts"].iter().all(|ext| !uri.ends_with(ext)) {
                    return Ok(None);
                }
                match params.text_document_position.text_document.uri.to_file_path(){
                    Ok(path) => (schema, path.sanitize()),
                    Err(error) => return Err(
                        ResponseError {
                            code: ErrorCode::InvalidParams as i32,
                            message: format!("Invalid file URI: {}: {}", *params.text_document_position.text_document.uri, error),
                            data: None,
                        }
                    ),
                }
            },
            Some(schema) if schema == "untitled" => (schema, params.text_document_position.text_document.uri.to_string()),
            _ => return Ok(None)
        };
        let path_buf = Path::new(&path);
        if let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(session, path_buf) {
            if SyncOdoo::is_non_main_manifest_file(session.st(), session.ep_mgr(), file_symbol, path_buf) {
                //If the file is not in main entry, and is a manifest file, we skip it
                return Ok(None);
            }

            let file_info = session.file_mgr().get_file_info(&path);
            if let Some(file_info) = file_info {
                if schema != "untitled" && !session.file_mgr()[file_info].file_info_ast.ast.is_built() {
                    FileInfo::prepare_ast(session, file_info);
                }
                let trigger_kind = params.context.as_ref()
                    .map_or(CompletionTriggerKind::INVOKED, |context| context.trigger_kind);
                let ast_kind = session.file_mgr()[file_info].file_info_ast.ast.kind();
                match ast_kind {
                    AstKind::JsAst => {
                        // the keys of a registry, at a string that names one; else TypeScript answers
                        if let Some(list) = crate::features::registry_keys::completion_js(session, file_info, params.text_document_position.position.line, params.text_document_position.position.character) {
                            return Ok(Some(CompletionResponse::List(list)));
                        }
                        // the names of an `orm` call: models, methods, fields
                        if let Some(list) = crate::features::orm_strings::completion(session, file_info, params.text_document_position.position.line, params.text_document_position.position.character) {
                            return Ok(Some(CompletionResponse::List(list)));
                        }
                        let module_scope = js_module_scope::importable_module_prefixes(session, &path);
                        let (line, character) = (params.text_document_position.position.line, params.text_document_position.position.character);
                        let copy = crate::core::js_patches::copy_at_cursor(session, file_info, line, character);
                        // names that only other modules add are hidden after `this.` and nowhere else
                        let native = {
                            let file = &session.file_mgr()[file_info];
                            let offset = file.position_to_offset(line, character, session.sync_odoo.encoding);
                            let before = file.text_document().map(|td| td.contents()[..offset.min(td.contents().len())].trim_end_matches(|c: char| c.is_alphanumeric() || c == '_' || c == '$').to_string());
                            before.filter(|before| before.ends_with("this.")).and_then(|_| session.sync_odoo.js_patches.native_names(session, &path, module_scope.as_deref()))
                        };
                        let (copy_line, copy_character) = crate::core::js_patches::to_copy_position(session, &path, line, character);
                        if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
                            let mut list = bridge.completion_list_for_content(&path, line, character, trigger_kind, true, module_scope.as_deref(), native.as_ref());
                            // inside a patch the real file offers words only where `super.` and the value of `super.x()` are
                            // typed: the class copy, at the same position, knows
                            // in the body of a patch that is a variable `this` is the object of the file: only the copy has the class
                            let in_tail = (copy_line, copy_character) != (line, character);
                            if let Some(copy) = copy && (in_tail || list.items.iter().all(|item| item.sort_text.as_deref() == Some("18"))) {
                                bridge.flush_copy_of(&path);
                                let from_copy = bridge.completion_list_for_content(&copy, copy_line, copy_character, trigger_kind, true, module_scope.as_deref(), native.as_ref());
                                if in_tail {
                                    // the class of the real file and the copy both: what the real file knows of `this` plus the copy's entries
                                    let mut merged = from_copy;
                                    merged.items.extend(std::mem::take(&mut list.items));
                                    // one entry of a name: the typed one, never a plain word (sort text "18") over it
                                    let plain = |item: &lsp_types::CompletionItem| item.sort_text.as_deref() == Some("18");
                                    let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
                                    let mut kept: Vec<lsp_types::CompletionItem> = Vec::with_capacity(merged.items.len());
                                    for item in merged.items {
                                        match at.get(&item.label) {
                                            Some(&index) => if plain(&kept[index]) && !plain(&item) { kept[index] = item; },
                                            None => { at.insert(item.label.clone(), kept.len()); kept.push(item); }
                                        }
                                    }
                                    merged.items = kept;
                                    list = merged;
                                } else if from_copy.items.iter().any(|item| item.sort_text.as_deref() != Some("18")) {
                                    list = from_copy;
                                }
                            }
                            return Ok(Some(CompletionResponse::List(list)));
                        }
                        return Ok(None);
                    },
                    AstKind::XmlAst => {
                        // a registry key of a view (`widget=""`), then the data and views of a module (fields, models, XML
                        // ids), else an OWL expression
                        if let Some(list) = crate::features::registry_keys::completion_xml(session, file_info, params.text_document_position.position.line, params.text_document_position.position.character) {
                            return Ok(Some(CompletionResponse::List(list)));
                        }
                        if let Some(list) = XmlCompletionFeature::autocomplete(
                            session,
                            file_symbol,
                            file_info,
                            params.text_document_position.position.line,
                            params.text_document_position.position.character,
                        ) {
                            return Ok(Some(CompletionResponse::List(list)));
                        }
                        if let Some(list) = owl_virtual::completion_xml_owl(session, file_info, params.text_document_position.position.line, params.text_document_position.position.character, trigger_kind) {
                            return Ok(Some(CompletionResponse::List(list)));
                        }
                    },
                    AstKind::CsvAst => {
                        if let Some(list) = crate::features::completion_csv::CsvCompletionFeature::autocomplete(
                            session,
                            file_symbol,
                            file_info,
                            params.text_document_position.position.line,
                            params.text_document_position.position.character,
                        ) {
                            return Ok(Some(CompletionResponse::List(list)));
                        }
                    },
                    AstKind::PythonAst => {
                        return Ok(CompletionFeature::autocomplete(session,
                            file_symbol,
                            file_info,
                            params.context,
                            params.text_document_position.position.line,
                            params.text_document_position.position.character
                        ));
                    },
                    _ => {}
                }
            }
        }
        Ok(None)
    }

    /// Fill in the deferred half of a JS/OWL completion item: its signature and docs — and,
    /// for auto-imports, the `import …;` edit — come back only from `completionEntryDetails`.
    /// Items carrying no resolve data (Python's) resolve to themselves.
    pub fn handle_completion_resolve(session: &mut SessionInfo, mut item: CompletionItem) -> Result<CompletionItem, ResponseError> {
        // Consume the data: it identified the entry for this round trip only.
        let Some(data) = item.data.take() else {
            return Ok(item);
        };
        let resolve: TsCompletionResolveData = match serde_json::from_value(data) {
            Ok(resolve) => resolve,
            Err(err) => {
                warn!("Unrecognized completion item data, resolving as-is: {}", err);
                return Ok(item);
            }
        };
        let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() else {
            return Ok(item);
        };
        let Some(details) = bridge.completion_entry_details(
            &resolve.file,
            resolve.line,
            resolve.character,
            &resolve.name,
            resolve.source.as_deref(),
            resolve.data.as_ref(),
        ) else {
            return Ok(item);
        };

        item.detail = details.detail.map(|detail| crate::core::js_patches::clean_names(session, Some(&resolve.file), &detail));
        item.documentation = details.documentation;
        // A virtual-doc item's edits are in coordinates the client never saw — never apply them.
        if !details.additional_text_edits.is_empty()
            && !owl_virtual::is_owl_artifact_path(&resolve.file) {
            item.additional_text_edits = Some(details.additional_text_edits);
        }
        Ok(item)
    }

    pub fn handle_did_change_configuration(_session: &mut SessionInfo, _params: DidChangeConfigurationParams) {
    }

    pub fn handle_did_change_workspace_folders(session: &mut SessionInfo, params: DidChangeWorkspaceFoldersParams) {
        if !params.event.removed.is_empty() {
            session.sync_odoo.closure_may_shrink = true;
        }
        {
            let file_mgr = session.file_mgr_mut();
            for added in params.event.added {
                file_mgr.add_workspace_folder(added.name.clone(), added.uri);
            }
            for removed in params.event.removed {
                file_mgr.remove_workspace_folder(removed.name.clone(), removed.uri);
            }
        }
        if SyncOdoo::set_lint_folders(session) {
            Self::relint_opened_files(session);
        }
        if SyncOdoo::unload_unneeded_modules(session) | SyncOdoo::load_workspace_closure(session) {
            BuildScheduler::process_rebuilds(session, false);
        }
    }

    /// Lints the open JS files again, with other configs.
    fn relint_opened_files(session: &mut SessionInfo) {
        for path in session.sync_odoo.opened_files.clone() {
            if let Some(info) = session.file_mgr().get_file_info(&path) {
                FileInfo::relint(session, info);
            }
        }
        if session.sync_odoo.state_init != InitState::NOT_READY {
            BuildScheduler::process_rebuilds(session, false);
        }
    }

    pub fn handle_did_change_watched_files(session: &mut SessionInfo, params: DidChangeWatchedFilesParams) {
        // A lint config changed: the next parse of each JS file reads the configs again, the open ones are linted now.
        let js_lint = session.sync_odoo.js_lint.clone();
        let is_lint_config =
            |event: &lsp_types::FileEvent| event.uri.to_file_path().is_ok_and(|path| js_lint.is_config(&path));
        let lint_config_changed = params.changes.iter().any(is_lint_config);
        let mut params = params;
        params.changes.retain(|event| !is_lint_config(event));
        if lint_config_changed {
            js_lint.clear();
            Self::relint_opened_files(session);
        }
        if params.changes.iter().any(|event| event.uri.as_str().ends_with(".js")) {
            session.sync_odoo.js_defined = Default::default();
        }
        let mut to_create = vec![];
        let mut to_delete = vec![];
        let mut to_change = vec![];
        let mut for_typescript = vec![];
        for event in params.changes {
            if event.uri.to_string().contains(".git") {
                continue;
            }
            match event.typ {
                FileChangeType::CREATED  => { to_create.push(FileCreate{uri: event.uri.to_string()}); }
                FileChangeType::DELETED => { to_delete.push(FileDelete{uri: event.uri.to_string()}); }
                FileChangeType::CHANGED => {
                    to_change.push(event.uri.clone());
                }
                _ => {
                    warn!("Invalid file change event, ignored: {event:?}");
                    continue;
                }
            }
            for_typescript.push((FileMgr::uri2pathname(event.uri.as_str()), event.typ));
        }
        // one event is one round of diagnostics: TypeScript hears every change at once, in the order of the client
        Self::tell_typescript(session, for_typescript.into_iter());
        if !to_create.is_empty() {
            Odoo::on_files_created(session, CreateFilesParams {
                files: to_create
            });
        }
        if !to_delete.is_empty() {
            Odoo::on_files_deleted(session, DeleteFilesParams {
                files: to_delete
            });
        }
        if !to_change.is_empty() {
            Odoo::handle_file_update(session, &to_change);
        }
    }

    fn handle_file_update(session: &mut SessionInfo, file_uris: &[Uri]) {
        if session.sync_odoo.state_init == InitState::NOT_READY {
            return
        }
        for uri in file_uris.iter() {
            let path = match uri.to_file_path() {
                Ok(path) => path,
                Err(error) => {
                    let msg = format!("Invalid file URI: {}: {}", **uri, error);
                    session.log_message(MessageType::ERROR, msg.clone());
                    warn!("{}", &msg);
                    continue;
                }
            };
            if Odoo::check_handle_config_file_update(session, &path) {
                continue; //config file update, handled by the config file handler
            }
            session.log_message(MessageType::INFO, format!("File update: {}", path.sanitize_cow()));
            SyncOdoo::refresh_unloaded_module_of_path(session, &path);
            let file_extension = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            let (valid, updated) = Odoo::update_file_cache(session, &path.sanitize_cow(), file_extension, None, -100, false);
            if updated && matches!(file_extension, "xml" | "csv") {
                DynamicXmlIds::loaded_file_changed(session, &path.sanitize());
            }
            if valid && updated {
                Odoo::update_file_index(session, &path, file_extension, false, true);
            }
        }
        js_declarations::sync_declarations(session);
        // a change on disk is no key press: the members document that it made waits for no request
        if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
            bridge.send_members_now();
        }
    }

    /// Whether the main entry holds the file at `path`.
    fn is_in_main_entry(session: &SessionInfo, path: &Path) -> bool {
        let Some(tree) = session.sync_odoo.path_to_main_entry_tree(path) else {
            return false;
        };
        let main_entry = &session.ep_mgr()[session.sync_odoo.get_main_entry()];
        let sanitized_path = path.sanitize_cow();
        !session
            .st()
            .get_symbol(main_entry.root().into(), tree.as_slice(), u32::MAX)
            .is_empty()
            || main_entry.data_file_symbols.contains_key(sanitized_path.as_ref())
            || main_entry.js_symbols.contains_key(sanitized_path.as_ref())
    }

    pub fn handle_did_open(session: &mut SessionInfo, params: DidOpenTextDocumentParams) {
        //to implement Incremental update of file caches, we have to handle DidOpen notification, to be sure
        // that we use the same base version of the file for future incrementation.
        match params.text_document.uri.scheme().map(|scheme| scheme.to_lowercase()) {
            Some(schema) if schema == "file" => {
                match params.text_document.uri.to_file_path(){
                    Ok(path) => {
                        let sanitized_path = path.sanitize_cow();
                        session.log_message(MessageType::INFO, format!("File opened: {}", sanitized_path));
                        let file_extension = path.extension().and_then(|s| s.to_str()).unwrap_or("");
                        if Odoo::is_po_extension(file_extension) {
                            let (valid, _updated) = Odoo::update_file_cache(session, &sanitized_path, file_extension, Some(&[TextDocumentContentChangeEvent{
                                range: None,
                                range_length: None,
                                text: params.text_document.text
                            }]), params.text_document.version, false);
                            if valid {
                                session.sync_odoo.opened_files.push(sanitized_path.to_string());
                                if session.sync_odoo.state_init != InitState::NOT_READY
                                    && SyncOdoo::load_module_of_path(session, &path)
                                {
                                    BuildScheduler::process_rebuilds(session, false);
                                }
                            }
                            return;
                        }
                        if ["js", "ts"].contains(&file_extension) && session.sync_odoo.tsserver_bridge.is_some() {
                            // Staged first, so the send below already carries the declarations
                            // and the module's importable JS.
                            let type_files = js_module_scope::type_files_for(session, &sanitized_path);
                            let importable_files = js_module_scope::importable_files_for(session, &sanitized_path);
                            let declaration_scope = js_module_scope::declaration_scope_for(session, &sanitized_path);
                            crate::features::owl_props::open_props_doc(
                                session,
                                &sanitized_path,
                                &params.text_document.text,
                            );
                            if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
                                bridge.stage_permanent_roots(&type_files);
                                bridge.stage_permanent_roots(&importable_files);
                                bridge.add_declaration_scope(&declaration_scope);
                            }
                            // the documents of ours join the project of this send, not a second one
                            js_declarations::sync_declarations(session);
                            if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
                                bridge.open_file(&sanitized_path, &params.text_document.text);
                                // `open_file` only sends when the file is a new root; covers re-opens.
                                bridge.commit_staged_roots();
                            }
                        }
                        let (valid, updated) = Odoo::update_file_cache(session, &sanitized_path, file_extension, Some(&[TextDocumentContentChangeEvent{
                            range: None,
                            range_length: None,
                            text: params.text_document.text
                        }]), params.text_document.version, false);
                        if updated && matches!(file_extension, "xml" | "csv") {
                            DynamicXmlIds::loaded_file_changed(session, &sanitized_path);
                        }
                        if updated && file_extension == "js" {
                            // the text of the editor is the one the index holds from now on
                            js_declarations::sync_declarations(session);
                            // an open is no key press: the members document that it made is sent now, not before the next request
                            if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
                                bridge.send_members_now();
                            }
                        }
                        if file_extension == "js" {
                            // the models this file names, now that it is open: the typed rows
                            crate::core::js_rows::sync(session);
                        }
                        if valid {
                            session.sync_odoo.opened_files.push(sanitized_path.to_string());
                            // pull diagnostics: the client pulls those of the file from now on,
                            // the ones pushed while it was closed would show twice
                            if session.sync_odoo.pull_diagnostics && session.file_mgr_mut().set_diagnostics_shown(sanitized_path.to_string(), false) {
                                use lsp_types::notification::{Notification, PublishDiagnostics};
                                let cleared = lsp_types::PublishDiagnosticsParams {
                                    uri: FileMgr::pathname2uri(&sanitized_path), diagnostics: vec![], version: None,
                                };
                                session.send_notification(PublishDiagnostics::METHOD, cleared);
                            }
                            if session.sync_odoo.state_init == InitState::NOT_READY {
                                return
                            }
                            let tree_path = path.to_tree_path();
                            // the registry keys of a file outside the workspace are validated once the editor opens it, and so is
                            // a file whose reports are out of date (see `Model::add_dependents_to_validation`)
                            let outdated = !updated && session.file_mgr().get_file_info(&sanitized_path)
                                .is_some_and(|info| session.file_mgr()[info].validated_hash.is_none());
                            if (outdated || matches!(file_extension, "xml" | "js")) && !SyncOdoo::is_in_workspace_or_entry(session, &sanitized_path)
                                && let Some(symbol) = SyncOdoo::symbol_of_file(session, &path, false)
                            {
                                SymbolTable::invalidate(session, symbol, BuildSteps::VALIDATION);
                                BuildScheduler::process_rebuilds(session, false);
                            }

                            if !Odoo::is_in_main_entry(session, &path) {
                                // modules_scope = "dependencies": a file of a module that is not
                                // loaded (outside the dependencies of the workspace). Load the
                                // module rather than making the file a custom entry point.
                                if SyncOdoo::load_module_of_path(session, &path) {
                                    BuildScheduler::process_rebuilds(session, false);
                                    // a file that its module does not import (a script) is its own entry, as below
                                    if Odoo::is_in_main_entry(session, &path) {
                                        return;
                                    }
                                }
                                // A didOpen can arrive before didCreate. If path is a new asset,
                                // load it here so it doesn't become a custom entry point
                                if ModuleSymbol::load_path_assets(session, &path) {
                                    BuildScheduler::process_rebuilds(session, false);
                                    return;
                                }
                                //main entry doesn't handle this file. Let's test customs entries, or create a new one
                                let custom_entry_points = session.sync_odoo.entry_point_mgr.custom_entry_points();
                                for &custom_entry in custom_entry_points {
                                    if session.ep_mgr()[custom_entry].path() == tree_path.sanitize_cow() {
                                        if updated{
                                            Odoo::update_file_index(session, &path, file_extension, true, false);
                                        }
                                        return;
                                    }
                                }
                                EntryPointMgr::create_new_custom_entry_for_path(session, &tree_path.sanitize_cow(), &sanitized_path);
                                BuildScheduler::process_rebuilds(session, false);
                            } else if updated || (file_extension == "xml" && session.file_mgr().get_file_info(&sanitized_path).is_some_and(|info| session.file_mgr()[info].has_xml_syntax_error())) {
                                // a file that does not parse is loaded again once it is open: its template names come from its repair
                                Odoo::update_file_index(session, &path, file_extension, true, false);
                            }
                        }
                    },
                    Err(error) => {
                        let msg = format!("Invalid file URI: {}: {}", *params.text_document.uri, error);
                        session.log_message(MessageType::ERROR, msg.clone());
                        session.show_message(MessageType::ERROR, msg.clone());
                        warn!("{}", &msg);
                    }
                }
            },
            Some(schema) if schema == "untitled" => {
                if !["python"].contains(&params.text_document.language_id.as_str()) {
                    return; // We only handle python temporary files
                }
                let path = params.text_document.uri.to_string(); // In VSCode it is Untitled-N
                let (valid, updated) = Odoo::update_file_cache(session, &path, "py", Some(&[TextDocumentContentChangeEvent{
                    range: None,
                    range_length: None,
                    text: params.text_document.text
                }]), params.text_document.version, false);
                if valid {
                    session.sync_odoo.opened_files.push(path.clone());
                    if session.sync_odoo.state_init == InitState::NOT_READY {
                        return
                    }
                    if updated {
                        SyncOdoo::unload_path(session, Path::new(&path));
                    }
                }
                EntryPointMgr::create_new_untitled_entry_for_path(session, &path);
                BuildScheduler::process_rebuilds(session, false);
            }, // temporary file
            Some(scheme) => {
                warn!("Unsupported URI scheme: {}", scheme);
            },
            None => {
                warn!("No URI scheme found");
            }
        }
    }

    pub fn handle_did_close(session: &mut SessionInfo, params: DidCloseTextDocumentParams) {
        let path = match params.text_document.uri.scheme().map(|scheme| scheme.to_lowercase()) {
            Some(schema) if schema == "file" => {
                match params.text_document.uri.to_file_path().map(|path_buf| path_buf.sanitize()){
                    Ok(path) => path,
                    Err(error) => {
                        warn!("Invalid file URI: {}: {}", params.text_document.uri.to_string(), error);
                        return;
                    }
                }
            },
            Some(schema) if schema == "untitled" =>params.text_document.uri.to_string(),
            Some(scheme) => {
                warn!("Unsupported URI scheme: {}", scheme);
                return;
            },
            None => {
                warn!("No URI scheme found");
                return;
            }
        };
        session.log_message(MessageType::INFO, format!("File closed: {path}"));
        crate::features::semantic_tokens_delta::SemanticTokensDeltaFeature::forget(&params.text_document.uri);
        session.sync_odoo.opened_files.retain(|x| x != &path);
        if (path.ends_with(".js") || path.ends_with(".ts"))
            && let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
                bridge.close_file(&path);
                crate::features::owl_props::close_props_doc(session, &path);
            }
        let file_mgr = session.file_mgr_mut();
        let file_info = file_mgr.get_file_info(&path);
        if let Some(file_info) = file_info {
            file_mgr[file_info].opened = false;
            file_mgr[file_info].version = None;
        }
        // an edit that was not saved is gone, also of a file that no module loads
        if path.ends_with(".xml") || path.ends_with(".csv") {
            DynamicXmlIds::loaded_file_changed(session, &path);
            session.request_delayed_rebuild();
        }
        let path_exists = !FileMgr::is_untitled(&path) && Path::new(&path).exists();
        let tree_path = Path::new(&path).to_tree_path().sanitize();
        // what was not saved is gone: the file is what is on the disk
        if path_exists
            && !Odoo::is_config_workspace_file(session, Path::new(&path))
            && session.file_mgr().get_file_info(&path).is_some()
        {
            let extension = Path::new(&path)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let updated = Odoo::update_file_cache(session, &path, &extension, None, -100, false) == (true, true);
            if updated && session.sync_odoo.state_init != InitState::NOT_READY {
                Odoo::update_file_index(session, Path::new(&path), &extension, false, false);
                let is_custom = session
                    .sync_odoo
                    .entry_point_mgr
                    .custom_entry_points()
                    .iter()
                    .any(|&entry| session.ep_mgr()[entry].path() == tree_path);
                if is_custom {
                    // the last build of a file that is its own entry point, removed below
                    BuildScheduler::process_rebuilds(session, false);
                }
            }
        }
        // the declarations follow the text that was read back
        js_declarations::sync_declarations(session);
        session
            .sync_odoo
            .entry_point_mgr
            .remove_entries_with_path(&mut session.sync_odoo.symbol_table, &tree_path);
        if !path_exists {
            let deleted = !FileMgr::is_untitled(&path) && session.sync_odoo.state_init != InitState::NOT_READY;
            if deleted {
                SyncOdoo::refresh_unloaded_module_of_path(session, Path::new(&path));
            }
            SyncOdoo::unload_path(session, Path::new(&path));
            FileMgr::delete_file_path(session, &path);
            if deleted {
                // deleted on the disk while it was open (`handle_did_delete` kept it): its users see that it is gone
                SyncOdoo::revalidate_uses_of_paths(session, std::slice::from_ref(&path));
                BuildScheduler::process_rebuilds(session, false);
            }
        } else if session.sync_odoo.has_only_external_symbols(Path::new(&path)) {
            FileMgr::delete_file_path(session, &path);
        } else if session.sync_odoo.pull_diagnostics
            && let Some(file_info) = session.file_mgr().get_file_info(&path)
        {
            // the client no longer pulls the diagnostics of the file: they are pushed again
            FileInfo::push_diagnostics_again(session, file_info);
        }
    }

    pub fn on_new_path(session: &mut SessionInfo, path: &str) {
        Self::replace_namespace(session, Path::new(path));
        SyncOdoo::refresh_unloaded_module_of_path(session, Path::new(path));
        SyncOdoo::reload_deleted(session, Path::new(path));
        ModuleSymbol::load_path_assets(session, Path::new(path));
        ModuleSymbol::load_path_data(session, Path::new(path));
        Self::search_symbols_to_rebuild(session, path);
        Self::create_module_if_in_addons(session, path);
    }

    /// The directory `path`, a namespace of a package, has its `__init__.py` again: the package imports it again.
    fn replace_namespace(session: &mut SessionInfo, path: &Path) {
        if !path.join("__init__.py").is_file() {
            return;
        }
        let entries: Vec<EntryPointKey> = session
            .ep_mgr()
            .iter_all()
            .filter(|&entry| session.ep_mgr()[entry].is_valid_for(path))
            .collect();
        for entry in entries {
            let tree = session.ep_mgr()[entry].get_tree_for_entry(path);
            let Some(&SymbolKey::Namespace(namespace)) = session
                .st()
                .get_symbol(session.ep_mgr()[entry].root().into(), tree.as_slice(), u32::MAX)
                .first()
            else {
                continue;
            };
            let Some(package) = session.st().get_file(namespace.into()) else {
                continue;
            };
            SymbolTable::unload(session, FileSystemSymbolKey::Namespace(namespace));
            SymbolTable::invalidate(session, package, BuildSteps::ARCH);
            return;
        }
    }

    fn search_symbols_to_rebuild(session: &mut SessionInfo, path: &str) {
        //search if the path does match a missing file path somewhere
        let tree = session.sync_odoo.path_to_main_entry_tree(Path::new(path));
        if let Some(tree) = tree
            && let Some(main) = session.sync_odoo.entry_point_mgr.main_entry_point() {
                EntryPoint::search_symbols_to_rebuild(session, main, path, tree);
            }
        let entries: Vec<EntryPointKey> = session.sync_odoo.entry_point_mgr.iter_all_but_main().collect();
        for entry in entries {
            // a custom entry also has copies of the files beside its own that it imports (`from .lib import x`)
            let custom = session.ep_mgr()[entry].typ() == EntryPointType::CUSTOM;
            if custom || session.ep_mgr()[entry].is_valid_for(Path::new(path)) {
                let tree = session.ep_mgr()[entry].get_tree_for_entry(Path::new(path));
                EntryPoint::search_symbols_to_rebuild(session, entry, path, tree);
            }
        }
    }

    fn create_module_if_in_addons(session: &mut SessionInfo, path: &str) {
        let path_for_tree = Path::new(path).to_tree_path();
        // test if the new path is a new module under odoo/addons namespace.
        let Some(parent_path) = path_for_tree.parent().map(|parent| parent.sanitize_cow().into_owned()) else {
            return;
        };
        // path may have been deleted and recreated since; restore it if still configured
        let already_registered = session.ep_mgr().addons_entry_points().iter()
            .any(|&entry| session.ep_mgr()[entry].path() == parent_path);
        if !already_registered && session.sync_odoo.config.addons_paths().contains(&parent_path) {
            let restored = EntryPointMgr::restore_addon_entry(session, &parent_path);
            if restored.is_some() {
                // Request restart to get a clean reload, but not early return -
                // also queue it in the build scheduler later, in case the client does not support `RestartNeeded`
                session.send_notification(OdooNotification::RestartNeeded, ());
            }
        }
        let Some(addons) = session.sync_odoo.addons_namespace() else {
            return;
        };
        if !session.st()[addons].directories().iter().any(|d| d.path == parent_path) {
            return;
        }
        if !SyncOdoo::accept_new_module(session, &path_for_tree) {
            return;
        }
        if let Some(module_symbol) = Self::create_or_replace_module(session, &path_for_tree, addons) {
            BuildScheduler::queue(session, BuildableSymbolKey::Module(module_symbol));
        }
    }
 
    /// Create the module at `path` under `addons`, or replace non-module symbol that already holds
    /// the name - e.g. namespace or a package before `__manifest__.py` existed.
    fn create_or_replace_module(session: &mut SessionInfo, path: &Path, addons: NamespaceKey) -> Option<ModuleKey> {
        let existing = match SymbolTable::create_module_from_path(session, path, addons) {
            Ok(module) => return Some(module),
            Err(CreateError::NothingOnDisk) => return None, // not a module dir
            Err(CreateError::Existing(existing)) => existing,
        };
        if let SymbolKey::Module(loaded) = existing
            && Path::new(&session.st()[loaded].path) == path
        {
            // its `__init__.py` is back: what imports it imports it again
            SymbolTable::unload(session, FileSystemSymbolKey::Module(loaded));
            return SymbolTable::create_module_from_path(session, path, addons).ok();
        }
        if let SymbolKey::Module(loaded) = existing
            && SyncOdoo::comes_before(session, path, Path::new(&session.st()[loaded].path))
        {
            // the module of an earlier addons path is back (the one that was loaded took over while it was gone)
            let name = session.st()[loaded].dir_name.to_string();
            let first = path.parent().map(|p| p.sanitize()).unwrap_or_default();
            SymbolTable::unload(session, FileSystemSymbolKey::Module(loaded));
            let module = SymbolTable::create_module_from_path(session, path, addons).ok();
            let (_, file_info) = FileMgr::update_file_info(session, &path.join("__manifest__.py").sanitize(), None, None, false);
            session.file_mgr_mut()[file_info].replace_diagnostics(DiagnosticSource::PY_ARCH, vec![]);
            FileInfo::publish_diagnostics(session, file_info);
            // every other copy of the name, not only the one just unloaded, now has this one in front of it
            let others: Vec<PathBuf> = session.st()[addons]
                .paths()
                .iter()
                .collect::<HashSet<_>>()
                .into_iter()
                .map(|p| Path::new(p).join(&name))
                .filter(|d| d != path && d.join("__manifest__.py").is_file())
                .collect();
            for dir in others {
                SyncOdoo::publish_shadowed(session, &dir.join("__manifest__.py").sanitize(), &name, &first);
            }
            return module;
        }
        if let SymbolKey::Module(loaded) = existing {
            // Two addons paths declare the same module name: keep first one
            warn!("module {} is already loaded, ignoring {}", session.st().name(existing), path.sanitize_cow());
            let name = session.st()[loaded].dir_name.to_string();
            let first = Path::new(&session.st()[loaded].path)
                .parent()
                .map(|p| p.sanitize())
                .unwrap_or_default();
            SyncOdoo::publish_shadowed(session, &path.join("__manifest__.py").sanitize(), &name, &first);
            return None;
        }
        let existing_fs_key = FileSystemSymbolKey::try_from(existing).ok()?;
        SymbolTable::unload(session, existing_fs_key);
        match SymbolTable::create_module_from_path(session, path, addons) {
            Ok(module) => Some(module),
            Err(CreateError::Existing(_)) => unreachable!("name freed by the unload just above"),
            Err(CreateError::NothingOnDisk) => {
                // only possible in a race condition: dir and/or __manifest__.py got removed
                // between the two calls to `create_module_from_path`
                error!("{} stopped being a module while replacing the previous symbol", path.sanitize_cow());
                None
            }
        }
    }

    /// Files changed on disk, for TypeScript, which does not watch them (see `TsServerBridge::files_changed`).
    fn tell_typescript(session: &mut SessionInfo, changes: impl Iterator<Item = (String, FileChangeType)>) {
        if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
            bridge.files_changed(&changes.collect::<Vec<_>>());
        }
    }

    pub fn handle_did_rename(session: &mut SessionInfo, params: RenameFilesParams) {
        Self::tell_typescript(session, params.files.iter().flat_map(|f| [
            (FileMgr::uri2pathname(&f.old_uri), FileChangeType::DELETED),
            (FileMgr::uri2pathname(&f.new_uri), FileChangeType::CREATED),
        ]));
        if session.sync_odoo.state_init == InitState::NOT_READY {
            return
        }
        for f in params.files.iter() {
            let old_path = FileMgr::uri2pathname(&f.old_uri);
            let new_path = FileMgr::uri2pathname(&f.new_uri);
            session.log_message(MessageType::INFO, format!("Renaming {} to {}", old_path, new_path));
            //1 - delete old uri
            session.sync_odoo.opened_files.retain(|x| x != &old_path.clone());
            SyncOdoo::unload_path(session, Path::new(&old_path));
            FileMgr::delete_path_recursive(session, &old_path);
            session.sync_odoo.entry_point_mgr.remove_entries_with_path(&mut session.sync_odoo.symbol_table, &old_path);
            BuildScheduler::process_rebuilds(session, false);
            //2 - create new document
            let new_path_buf = Path::new(&new_path);
            let new_path_updated = new_path_buf.to_tree_path().sanitize();
            Odoo::on_new_path(session, &new_path_updated);
            SyncOdoo::revalidate_uses_of_paths(session, &[old_path, new_path]);
            BuildScheduler::process_rebuilds(session, false);
        }
        js_declarations::sync_declarations(session);
    }

    pub fn handle_did_create(session: &mut SessionInfo, params: CreateFilesParams) {
        Self::tell_typescript(session, params.files.iter().map(|f| (FileMgr::uri2pathname(&f.uri), FileChangeType::CREATED)));
        Self::on_files_created(session, params);
    }

    fn on_files_created(session: &mut SessionInfo, params: CreateFilesParams) {
        if session.sync_odoo.state_init == InitState::NOT_READY {
            return
        }
        for f in params.files.iter() {
            let path = FileMgr::uri2pathname(&f.uri);
            let path_updated = Path::new(&path).to_tree_path().to_str().unwrap().to_string();
            session.log_message(MessageType::INFO, format!("Creating {}", path.clone()));
            Odoo::on_new_path(session, &path_updated);
        }
        let paths: Vec<String> = params.files.iter().map(|f| FileMgr::uri2pathname(&f.uri)).collect();
        SyncOdoo::revalidate_uses_of_paths(session, &paths);
        BuildScheduler::process_rebuilds(session, false);
        js_declarations::sync_declarations(session);
    }

    pub fn handle_did_delete(session: &mut SessionInfo, params: DeleteFilesParams) {
        Self::tell_typescript(session, params.files.iter().map(|f| (FileMgr::uri2pathname(&f.uri), FileChangeType::DELETED)));
        Self::on_files_deleted(session, params);
    }

    fn on_files_deleted(session: &mut SessionInfo, params: DeleteFilesParams) {
        if session.sync_odoo.state_init == InitState::NOT_READY {
            return
        }
        for f in params.files.iter() {
            let path = FileMgr::uri2pathname(&f.uri);
            session.log_message(MessageType::INFO, format!("Deleting {}", path));
            SyncOdoo::refresh_unloaded_module_of_path(session, Path::new(&path));
            let file_mgr = session.file_mgr();
            let is_open_file = file_mgr.get_file_info(&path).is_some_and(|fi| file_mgr[fi].opened);
            if !is_open_file {
                SyncOdoo::unload_path(session, Path::new(&path));
                FileMgr::delete_path_recursive(session, &path);
                session.sync_odoo.entry_point_mgr.remove_entries_with_path(&mut session.sync_odoo.symbol_table, &Path::new(&path).to_tree_path().sanitize_cow());
            }
        }
        let paths: Vec<String> = params.files.iter().map(|f| FileMgr::uri2pathname(&f.uri)).collect();
        SyncOdoo::revalidate_uses_of_paths(session, &paths);
        BuildScheduler::process_rebuilds(session, false);
        js_declarations::sync_declarations(session);
    }

    pub fn handle_did_change(session: &mut SessionInfo, params: DidChangeTextDocumentParams) {
        let (scheme, path) = match params.text_document.uri.scheme().map(|scheme| scheme.to_lowercase()) {
            Some(schema) if schema == "file" => {
                match params.text_document.uri.to_file_path(){
                    Ok(path) => (schema, path.sanitize()),
                    Err(error) => {
                        warn!("Invalid file URI: {}: {}", params.text_document.uri.to_string(), error);
                        return;
                    }
                }
            },
            Some(scheme) if scheme == "untitled" => (scheme, params.text_document.uri.to_string()),
            Some(scheme) => {
                warn!("Unsupported URI scheme: {}", scheme);
                return;
            },
            None => {
                warn!("No URI scheme found");
                return;
            },
        };
        let path_buf = Path::new(&path);
        session.log_message(MessageType::INFO, format!("File changed: {}", path));
        let file_extension = match scheme.as_str() {
            "file" => path_buf.extension().and_then(|s| s.to_str()).unwrap_or(""),
            "untitled" => "py",
            _ => return,
        };
        let (valid, updated) = Odoo::update_file_cache(session, &path, file_extension, Some(&params.content_changes), params.text_document.version, true);
        if updated && matches!(file_extension, "xml" | "csv") {
            DynamicXmlIds::loaded_file_changed(session, &path);
        }
        if session.sync_odoo.state_init != InitState::NOT_READY && valid && updated {
            Odoo::update_file_index(session, path_buf, file_extension, false, false);
            if file_extension == "js" {
                // before the change reaches TypeScript, so that its diagnostics already see the new types; sends
                // nothing unless a registration changed in a way that shows
                js_declarations::sync_declarations(session);
            }
            if ["js", "ts"].contains(&file_extension)
                && let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
                    for change in &params.content_changes {
                        match change.range {
                            Some(range) => {
                                bridge.change_file(
                                    &path,
                                    range.start.line,
                                    range.start.character,
                                    range.end.line,
                                    range.end.character,
                                    &change.text,
                                );
                            }
                            None => {
                                // Full-document replacement — re-open the file with the new content.
                                bridge.open_file(&path, &change.text);
                            }
                        }
                    }
                    crate::features::owl_props::refresh_props_doc(session, &path);
                }
        }
    }

    pub fn handle_did_save(session: &mut SessionInfo, params: DidSaveTextDocumentParams) {
        let path = match params.text_document.uri.to_file_path() {
            Ok(path) => path,
            Err(error) => {
                let msg = format!("Invalid file URI: {}: {}", *params.text_document.uri, error);
                session.log_message(MessageType::ERROR, msg.clone());
                warn!("{}", &msg);
                return;
            }
        };
        if Odoo::check_handle_config_file_update(session, &path) {
            return; //config file update, handled by the config file handler
        }
        session.log_message(MessageType::INFO, format!("File saved: {}", path.sanitize_cow()));
        //No need to update the index on save, as the file change event will do it
        //Odoo::update_file_index(session, path,true, false, false);
    }

    /// Whether `extension` (no leading dot) is a source kind the server processes.
    /// JS/TS are excluded when `disable_javascript` is set.
    fn is_recognized_extension(session: &SessionInfo, extension: &str) -> bool {
        match extension {
            "py" | "xml" | "csv" => true,
            "js" | "ts" => !session.sync_odoo.config.is_javascript_disabled(),
            _ => false,
        }
    }

    /// Whether `extension` (no leading dot) is a gettext catalogue: cached text, read by `po_navigation`.
    fn is_po_extension(extension: &str) -> bool {
        extension.eq_ignore_ascii_case("po") || extension.eq_ignore_ascii_case("pot")
    }

    // return (valid, updated) booleans
    // if the file has been updated, is valid for an index reload, and contents have been changed
    // `is_edit`: a didChange. The diagnostics of a Python file wait for the validation (`FileInfo::hold_diagnostics`)
    fn update_file_cache(session: &mut SessionInfo, path: &str, extension: &str, content: Option<&[TextDocumentContentChangeEvent]>, version: i32, is_edit: bool) -> (bool, bool) {
        if Odoo::is_recognized_extension(session, extension) || Odoo::is_po_extension(extension) || Odoo::is_config_workspace_file(session, Path::new(path)){
            session.log_message(MessageType::INFO, format!("File Change Event: {}, version {}", path, version));
            // only a file of the workspace is validated, once the server is ready
            let before = (is_edit && matches!(extension, "py" | "pyi") && session.sync_odoo.state_init != InitState::NOT_READY && SyncOdoo::is_in_workspace_or_entry(session, path))
                .then(|| session.file_mgr().get_file_info(path).map(|file_info| FileInfo::diagnostics_before_edit(session, file_info)).unwrap_or_default());
            let (file_updated, file_info) = FileMgr::update_file_info(session, path, content, Some(version), false);
            let valid = !session.file_mgr()[file_info].opened || version >= 0;
            match before {
                Some(before) if file_updated && valid => FileInfo::hold_diagnostics(session, file_info, before),
                // opened, or read again from the disk: as before any edit
                _ if file_updated => FileInfo::release_diagnostics(session, file_info),
                _ => FileInfo::publish_diagnostics(session, file_info), //To push potential syntax errors or refresh previous one
            }
            return (valid, file_updated);
        }
        (false, false)
    }

    pub fn update_file_index(session: &mut SessionInfo, path: &Path, extension: &str, _is_open: bool, force_delay: bool) {
        if Odoo::is_recognized_extension(session, extension) || Odoo::is_config_workspace_file(session, path){
            SessionInfo::request_update_file_index(session, path, force_delay);
        }
    }

    pub(crate) fn handle_document_symbols(session: &mut SessionInfo<'_>, params: DocumentSymbolParams) -> Result<Option<DocumentSymbolResponse>, ResponseError> {
        session.log_message(MessageType::INFO, format!("Document symbol requested for {}",
            params.text_document.uri.as_str(),
        ));
        let (schema, path) = match params.text_document.uri.scheme().map(|scheme| scheme.to_lowercase()) {
            Some(schema) if schema == "file" => {
                let uri = params.text_document.uri.to_string();
                if !uri.ends_with(".py") && !uri.ends_with(".pyi") && !uri.ends_with(".xml") && !uri.ends_with(".csv") && !uri.ends_with(".js") && !uri.ends_with(".ts") {
                    return Ok(None);
                }
                match params.text_document.uri.to_file_path(){
                    Ok(path) => (schema, path.sanitize()),
                    Err(error) => {
                        warn!("Invalid file URI: {}: {}", params.text_document.uri.to_string(), error);
                        return Ok(None);
                    }
                }
            },
            Some(schema) if schema == "untitled" => (schema, params.text_document.uri.to_string()),
            Some(scheme) => {
                warn!("Unsupported URI scheme: {}", scheme);
                return Ok(None);
            },
            None => {
                warn!("No URI scheme found");
                return Ok(None);
            }
        };
        let file_info = session.file_mgr().get_file_info(&path);
        if let Some(file_info) = file_info {
            if schema != "untitled" && !session.file_mgr()[file_info].file_info_ast.ast.is_built() {
                FileInfo::prepare_ast(session, file_info);
            }
            return Ok(DocumentSymbolFeature::get_symbols(session, file_info));
        }
        Ok(None)
    }

    pub fn handle_workspace_symbols(session: &mut SessionInfo<'_>, params: WorkspaceSymbolParams) -> Result<Option<WorkspaceSymbolResponse>, ResponseError> {
        session.log_message(MessageType::INFO, format!("Workspace Symbol requested with query {}",
            params.query,
        ));
        WorkspaceSymbolFeature::get_workspace_symbols(session, params.query)
    }

    pub fn handle_workspace_symbols_resolve(session: &mut SessionInfo<'_>, symbol: WorkspaceSymbol) -> Result<WorkspaceSymbol, ResponseError> {
        session.log_message(MessageType::INFO, format!("Workspace Symbol Resolve for symbol {}",
            symbol.name,
        ));
        WorkspaceSymbolFeature::resolve_workspace_symbol(session, &symbol)
    }

    /// Checks if the given path is a configuration file under one of the workspace folders.
    fn is_config_workspace_file(session: &mut SessionInfo, path: &Path) -> bool {
        session.file_mgr()
        .get_processed_workspace_folders()
        .iter()
        .any(|(_, ws_dir)| path.starts_with(ws_dir) && path.ends_with("odools.toml"))
    }

    /// Checks if the given path is a configuration file and handles the update accordingly.
    /// Returns true if the path is a configuration file and was handled, false otherwise.
    fn check_handle_config_file_update(session: &mut SessionInfo, path: &Path) -> bool {
        // Check if the change is affecting a config file
        if Odoo::is_config_workspace_file(session, path) {
            let config_name = session.sync_odoo.selected_config.clone().unwrap_or(DEFAULT_PROFILE_NAME.to_string());
            if config_name == DISABLED_PROFILE_NAME {
                return true; // No processing needed for disabled configuration
            }
            let config_result = config::get_configuration(session)
                .and_then(|(cfg_map, cfg_file)| {
                    cfg_map.get(&config_name)
                        .cloned()
                        .ok_or_else(|| format!("Unable to find selected configuration \"{config_name}\""))
                        .map(|config| (config, cfg_file))
                });

            match config_result {
                Ok((new_config, cfg_file)) => {
                    Odoo::handle_config_update(session, new_config, cfg_file);
                }
                Err(err) => {
                    // Invalid config, send a notification to the user and add the error to the logs
                    let msg = format!("Invalid configuration file: {err}.");
                    error!("{msg}");
                    session.show_message(MessageType::ERROR, msg.clone());
                    // The popup is transient; also record it as a persistent diagnostic so
                    // it stays visible in the status bar/tooltip until the config is fixed.
                    session.send_config_diagnostic(ConfigDiagnosticAction::EXTEND, &[
                        ConfigDiagnosticMessage {
                            level: ConfigDiagnosticMessageLevel::ERROR,
                            message: msg,
                        }
                    ]);
                }
            }
            true
        }
        else {
            false
        }
    }

    pub fn handle_config_update(session: &mut SessionInfo, new_config: ConfigEntry, cfg_file: ConfigView) {
        if config::needs_restart(&session.sync_odoo.config, &new_config) {
            // Changes require a restart, ask the client to restart the server
            session.send_notification(OdooNotification::RestartNeeded, ());
            return;
        }
        // Changes can be applied without restart
        let languages_changed = session.sync_odoo.config.additional_languages() != new_config.additional_languages();
        session.sync_odoo.config_file = Some(cfg_file);
        // Recalculate diagnostic filters
        session.sync_odoo.config = new_config;
        FileMgr::update_all_file_diagnostic_filters(session);
        session.update_delay_thread_delay_duration(session.sync_odoo.config.auto_refresh_delay());
        if languages_changed {
            SyncOdoo::revalidate_language_dependents(session);
            BuildScheduler::process_rebuilds(session, false);
        }
    }

    pub fn handle_tsserver_new_diagnostics(session: &mut SessionInfo<'_>, msg: TsServerDiagnostics) {
        let file_mgr = session.file_mgr();
        let file_path = Path::new(&msg.file).sanitize();
        if let Some(file_info) = file_mgr.get_file_info(&file_path) {
            let diagnostics: Vec<Diag> = msg.diagnostics.into_iter().map(|d| {
                let TsDiagnostic { range, severity, code, message } = d;
                let text_range = {
                    let fi = &session.file_mgr()[file_info];
                    let start = fi.position_to_offset(range.start.line, range.start.character, PositionEncoding::Utf16);
                    let end = fi.position_to_offset(range.end.line, range.end.character, PositionEncoding::Utf16);
                    range_to_text_range(start..end)
                };
                Diag::external(code, message, text_range, severity)
            }).collect();
            session.file_mgr_mut()[file_info].replace_diagnostics(msg.diagnostic_level, diagnostics); //TsServer will alwayse use ARCH/ARCH_EVAL and VALIDATION level to store diagnostics, while SYNTAX is reserved to OXC
            FileInfo::publish_diagnostics(session, file_info);
        } else {
            warn!("Received diagnostics for unknown file: {}", msg.file);
        }
    }
}

/// The watchers the client registers on `workspace/didChangeWatchedFiles`: the source files of Odoo, the JS lint
/// configs and `odools.toml` in the workspace.
pub(crate) fn watched_file_watchers() -> Vec<FileSystemWatcher> {
    let all = Some(WatchKind::Change | WatchKind::Create | WatchKind::Delete);
    vec![
        FileSystemWatcher { glob_pattern: GlobPattern::String("**/*.{py,pyi,xml,csv,js,ts}".to_string()), kind: all },
        // JS lint configs (see `js_lint`)
        FileSystemWatcher { glob_pattern: GlobPattern::String(crate::core::js_lint::watch_glob()), kind: all },
        // the configuration of the server in the workspace (`check_handle_config_file_update`)
        FileSystemWatcher { glob_pattern: GlobPattern::String("**/odools.toml".to_string()), kind: all },
    ]
}

#[cfg(test)]
mod watched_file_watchers_tests {
    use super::watched_file_watchers;
    use lsp_types::GlobPattern;

    #[test]
    fn watches_the_workspace_configuration() {
        let globs: Vec<String> = watched_file_watchers().into_iter().map(|watcher| match watcher.glob_pattern {
            GlobPattern::String(glob) => glob,
            other => panic!("expected a string glob, got {other:?}"),
        }).collect();
        assert!(globs.iter().any(|glob| glob == "**/odools.toml"), "{globs:?}");
        assert!(globs.iter().any(|glob| glob.contains("tsconfig") || glob.contains("oxlint") || glob.contains("biome")), "{globs:?}");
    }
}
