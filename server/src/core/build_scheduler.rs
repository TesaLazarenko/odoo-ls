use crate::core::file_mgr::{FileInfo, FileMgr};
use std::{path::Path, sync::atomic::Ordering};

use lsp_types::MessageType;
use tracing::{error, info, trace};

use crate::{S, constants::{BuildStatus, BuildSteps, DEBUG_REBUILD_NOW, DEBUG_STEPS, DEBUG_THREADS, MAX_WATCHED_FILES_UPDATES_BEFORE_RESTART}, core::{csv_validation::CsvValidator, entry_point::EntryPointKey, import_resolver::ImportCache, js_validator::JsValidator, odoo::{InitState, OdooNotification, Yield}, python_arch_builder::PythonArchBuilder, python_arch_eval::PythonArchEval, python_validator::PythonValidator, runtime_fields::RuntimeFields, symbols::{SymbolTable, symbol_keys::{BuildableSymbolKey, ClassKey, FunctionKey, KeyValidator, SymbolKey}, symbol_table_impl::{CreateError, PendingInvalidations}}, test_guards::CheckMethods, xml_validation::XmlValidator}, fifo_ptr_weak_hash_set::FifoWeakHashSet, progress_reporter::ProgressReporterRemaining, threads::SessionInfo, tree::Tree, utils::{HashMap, HashSet, PathSanitizer}};

#[derive(Debug, Clone)]
pub struct BuildScheduler {
    rebuild_arch: FifoWeakHashSet<BuildableSymbolKey>,
    rebuild_arch_eval: FifoWeakHashSet<BuildableSymbolKey>,
    /// Functions of the python files waiting for validation, whose ARCH has to be built. They
    /// are built after the ARCH and ARCH_EVAL of all files, but before any validation (see `queue_functions`).
    rebuild_func_arch: FifoWeakHashSet<BuildableSymbolKey>,
    /// Same as `rebuild_func_arch`, for the ARCH_EVAL of the functions, once all their ARCH are built
    rebuild_func_arch_eval: FifoWeakHashSet<BuildableSymbolKey>,
    rebuild_validation: FifoWeakHashSet<BuildableSymbolKey>,
    /// Invalidations requested while something is being built
    pending_invalidations: PendingInvalidations,
}

macro_rules! bs {
    ($session:expr) => {
        $session.sync_odoo.build_scheduler
    };
}

impl Default for BuildScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl BuildScheduler {
    pub fn new() -> Self {
        BuildScheduler {
            rebuild_arch: FifoWeakHashSet::new(),
            rebuild_arch_eval: FifoWeakHashSet::new(),
            rebuild_func_arch: FifoWeakHashSet::new(),
            rebuild_func_arch_eval: FifoWeakHashSet::new(),
            rebuild_validation: FifoWeakHashSet::new(),
            pending_invalidations: PendingInvalidations::default(),
        }
    }

    pub(crate) fn pending_invalidations(&mut self) -> &mut PendingInvalidations {
        &mut self.pending_invalidations
    }

    /// Run `operation` while deferring the invalidations it requests, until the next call to
    /// `SymbolTable::apply_pending_invalidations` (see `SymbolTable::invalidate`). Used for the builds, and for
    /// operations that invalidate the same symbols many times.
    pub fn defer_invalidations<R>(session: &mut SessionInfo, operation: impl FnOnce(&mut SessionInfo) -> R) -> R {
        bs!(session).pending_invalidations.begin_deferral();
        let result = operation(session);
        bs!(session).pending_invalidations.end_deferral();
        result
    }

    /// While `hold` is set, the invalidations of sub functions wait until it is unset, even when
    /// `SymbolTable::apply_pending_invalidations` is called: the first build of the modules uses it, as the
    /// functions built on demand meanwhile would be invalidated again and again.
    pub fn hold_sub_functions_invalidations(session: &mut SessionInfo, hold: bool) {
        bs!(session).pending_invalidations.set_hold_sub_functions(hold);
    }

    /// Build one item from the build queues, preferably ARCH, then ARCH_EVAL, then the functions and
    /// VALIDATION if `validation` is `true`, after applying the invalidations requested by the previous builds.
    /// Returns true if an item was built, false if all queues are empty.
    pub fn build_one(session: &mut SessionInfo, entry: EntryPointKey, validation: bool) -> bool {
        // nothing is being built between two items
        FileMgr::enforce_ast_budget(session);
        SymbolTable::apply_pending_invalidations(session);
        Self::defer_invalidations(session, |session| Self::build_one_impl(session, entry, validation))
    }

    fn build_one_impl(session: &mut SessionInfo, entry: EntryPointKey, validation: bool) -> bool {
        while let Some(symbol) = bs!(session).rebuild_arch.pop_front_valid(&session.sync_odoo.symbol_table) {
            if let Some(python_buildable) = symbol.as_python_buildable()
            && let Some(mut builder) = PythonArchBuilder::new(session.st(), entry, python_buildable) {
                builder.load_arch(session);
                return true;
            }
        }
        while let Some(symbol) = bs!(session).rebuild_arch_eval.pop_front_valid(&session.sync_odoo.symbol_table) {
            if let Some(python_buildable) = symbol.as_python_buildable()
            && let Some(mut builder) = PythonArchEval::new(session.st(), entry, python_buildable) {
                builder.eval_arch(session);
                return true;
            }
        }
        if !validation {
            return false;
        }
        if Self::build_one_function(session) || RuntimeFields::settle(session) {
            return true;
        }
        if let Some(symbol) = bs!(session).rebuild_validation.pop_front_valid(&session.sync_odoo.symbol_table) {
            Self::validate(session, symbol.into(), entry);
            return true;
        }
        false
    }

    /// Build the ARCH, or if all ARCH are done, the ARCH_EVAL, of one queued function.
    /// Returns true if a function was built, false if the function queues are empty.
    fn build_one_function(session: &mut SessionInfo) -> bool {
        for step in [BuildSteps::ARCH, BuildSteps::ARCH_EVAL] {
            loop {
                let queue = match step {
                    BuildSteps::ARCH => &mut bs!(session).rebuild_func_arch,
                    _ => &mut bs!(session).rebuild_func_arch_eval,
                };
                let Some(function) = queue.pop_front_valid(&session.sync_odoo.symbol_table) else {
                    break;
                };
                if !session.st().ready_for_step(function, step) {
                    continue; // already built (by a dependent evaluation or the build of its parent function)
                }
                if DEBUG_STEPS {
                    trace!("PROCESSING FUNCTION FROM {step:?} - {}", session.st().debug_path(function.into()));
                }
                BuildScheduler::build_now(session, function, step);
                if step == BuildSteps::ARCH {
                    Self::queue_function(session, function);
                }
                return true;
            }
        }
        false
    }

    /// Queue the functions of `file` that are not built yet, if `file` is waiting for its validation:
    /// they have to be built (ARCH and ARCH_EVAL) before the validation of any file.
    pub fn queue_functions(session: &mut SessionInfo, file: impl Into<BuildableSymbolKey>) {
        let file = file.into();
        if !bs!(session).rebuild_validation.contains(&file) || !matches!(file, BuildableSymbolKey::File(_) | BuildableSymbolKey::PythonPackage(_) | BuildableSymbolKey::Module(_)) {
            return;
        }
        for function in session.st().iter_inner_functions(file.into()) {
            Self::queue_function(session, function.into());
        }
    }

    fn queue_function(session: &mut SessionInfo, function: BuildableSymbolKey) {
        let current_step = session.st().get_current_build_step(function);
        if session.st().build_status(function, current_step) != BuildStatus::PENDING {
            return;
        }
        match current_step {
            BuildSteps::ARCH => bs!(session).rebuild_func_arch.insert(function),
            BuildSteps::ARCH_EVAL => bs!(session).rebuild_func_arch_eval.insert(function),
            BuildSteps::VALIDATION => {}, // validated with its file
        }
    }

    /**
     * Queue the rebuild of a symbol. the symbol.build_step has to be set first, so this method knows what has to be rebuilt
     */
    pub fn queue(session: &mut SessionInfo, symbol: impl Into<BuildableSymbolKey>) {
        let symbol = symbol.into();
        let current_step = session.st().get_current_build_step(symbol);
        if session.st().build_status(symbol, current_step) != BuildStatus::PENDING {
            return;
        }
        if DEBUG_STEPS {
            trace!("QUEUED FOR {current_step:?} - {}", session.sync_odoo.symbol_table.debug_path(symbol.into()));
        }
        match current_step {
            BuildSteps::ARCH => bs!(session).rebuild_arch.insert(symbol),
            BuildSteps::ARCH_EVAL => bs!(session).rebuild_arch_eval.insert(symbol),
            BuildSteps::VALIDATION => {
                bs!(session).rebuild_validation.insert(symbol);
                Self::queue_functions(session, symbol);
            }
        }
    }

    /// Returns true if `symbol` is in the queue of its current build step
    /// Do not pass a function
    pub fn is_queued(session: &SessionInfo, symbol: impl Into<BuildableSymbolKey>) -> bool {
        let symbol = symbol.into();
        match session.st().get_current_build_step(symbol) {
            BuildSteps::ARCH => bs!(session).rebuild_arch.contains(&symbol),
            BuildSteps::ARCH_EVAL => bs!(session).rebuild_arch_eval.contains(&symbol),
            BuildSteps::VALIDATION => bs!(session).rebuild_validation.contains(&symbol),
        }
    }

    pub fn get_rebuild_queue_size(session: &mut SessionInfo) -> usize {
        bs!(session).rebuild_arch.len() +
        bs!(session).rebuild_arch_eval.len() +
        Self::functions_queue_len(session) +
        bs!(session).rebuild_validation.len()
    }

    fn functions_queue_len(session: &SessionInfo) -> usize {
        bs!(session).rebuild_func_arch.len() + bs!(session).rebuild_func_arch_eval.len()
    }

    fn has_work(session: &SessionInfo) -> bool {
        Self::has_builds(session) || !bs!(session).rebuild_validation.is_empty()
    }

    /// Queued work before the validations: files or functions to build.
    fn has_builds(session: &SessionInfo) -> bool {
        !bs!(session).rebuild_arch.is_empty() || !bs!(session).rebuild_arch_eval.is_empty() || Self::functions_queue_len(session) > 0
    }

    /// Queued work, or modules created and not built yet (`pending_modules`).
    fn has_work_or_pending(session: &SessionInfo) -> bool {
        Self::has_work(session) || !session.sync_odoo.pending_modules.is_empty()
    }

    /// Remaining validation work, including the functions to build before the validation
    pub fn validation_queue_len(session: &mut SessionInfo) -> usize {
        Self::functions_queue_len(session) + bs!(session).rebuild_validation.len()
    }

    fn pop_item(session: &mut SessionInfo, step: BuildSteps) -> Option<BuildableSymbolKey> {
        // Validation does not produce anything that would be needed for another validation, so we can simply pop from the validation queue,
        // and skip all the dependency checks for validation.
        if step == BuildSteps::VALIDATION {
            return bs!(session).rebuild_validation.pop_front_valid(&session.sync_odoo.symbol_table);
        }
        //Part 1: Find the symbol with a unmutable set
        let set =  match step {
            BuildSteps::ARCH => &bs!(session).rebuild_arch,
            BuildSteps::ARCH_EVAL => &bs!(session).rebuild_arch_eval,
            BuildSteps::VALIDATION => &bs!(session).rebuild_validation,
        };
        // the one that waits for the fewest others, the first that waits for none. ARCH: in the order of the imports of
        // a fresh server, as Python runs them. A file builds the files it imports with `*` when it reads the import
        // (`build_arch_in_import_order`): where the imports enter a cycle gives the names of the others. Files out of
        // the workspace keep no dependencies, a file loaded again has none yet; a plain import is not read before ARCH_EVAL.
        let mut selected: Option<(u32, u32, BuildableSymbolKey)> = None;
        for sym in set.iter_valid(&session.sync_odoo.symbol_table) {
            let file = session.sync_odoo.symbol_table.get_file(sym.into()).unwrap();
            // Queues of previous steps are empty at this point, only dependencies on the current step can be pending
            let current_count = session.sync_odoo.symbol_table.get_all_dependencies(file, step).get(step as usize)
                .map(|dep_set| dep_set.iter_valid(&session.sync_odoo.symbol_table)
                    .filter(|&dep| set.contains(&dep.into()))
                    .count() as u32)
                .unwrap_or(0);
            let order = if step == BuildSteps::ARCH { session.sync_odoo.symbol_table.arch_order(file) } else { u32::MAX };
            if selected.is_none_or(|(selected_order, selected_count, _)| (order, current_count) < (selected_order, selected_count)) {
                selected = Some((order, current_count, sym));
                if current_count == 0 && step != BuildSteps::ARCH {
                    break;
                }
            }
        }
        let selected_sym = selected.map(|(_, _, sym)| sym);
        let set =  match step {
            BuildSteps::ARCH_EVAL => &mut bs!(session).rebuild_arch_eval,
            BuildSteps::VALIDATION => &mut bs!(session).rebuild_validation,
            _ => &mut bs!(session).rebuild_arch,
        };
        if selected_sym.is_none() {
            set.clear(); //remove any potential dead weak ref
            return None;
        }
        let selected_sym_unwrapped = selected_sym.unwrap();
        if !set.remove(&selected_sym_unwrapped) {
            panic!("Unable to remove selected symbol from rebuild set")
        }
        Some(selected_sym_unwrapped)
    }

    /// The files queued for validation whose diagnostics wait for it (`FileInfo::hold_diagnostics`)
    fn edited_files_to_validate(session: &SessionInfo) -> Vec<BuildableSymbolKey> {
        if !session.file_mgr().has_awaiting_validation() {
            return vec![];
        }
        let is_awaiting = |symbol: &BuildableSymbolKey| {
            symbol.as_source_file_key().is_some_and(|file| session.file_mgr().is_path_awaiting_validation(session.st().file_path(file)))
                || matches!(symbol, BuildableSymbolKey::Module(module)
                    if session.file_mgr().is_path_awaiting_validation(&Path::new(&session.st()[*module].path).join("__manifest__.py").sanitize_cow()))
        };
        bs!(session).rebuild_validation.iter_valid(&session.sync_odoo.symbol_table).filter(is_awaiting).collect()
    }

    fn add_from_self_reload(session: &mut SessionInfo) {
        for (weak_sym, path, by_itself) in std::mem::take(&mut session.sync_odoo.must_reload_paths) {
            let Some(parent) = weak_sym.upgrade(session.st()) else {
                continue;
            };
            let in_addons = session.sync_odoo.get_main_entry_tree(parent) == (&["odoo", "addons"], &[]);
            let new_symbol = match SymbolTable::create_from_path(session, Path::new(&path), parent, in_addons) {
                Ok(symbol) => symbol,
                Err(CreateError::NothingOnDisk) => continue,
                // imported since
                Err(CreateError::Existing(_)) if !by_itself => continue,
                Err(CreateError::Existing(existing)) => panic!(
                   "reload path {path} still occupied by {existing:?}: unload failed to unlink it" 
                ),
            };
            if !by_itself {
                if let Some(buildable) = new_symbol.as_buildable_symbol_key() {
                    BuildScheduler::queue(session, buildable);
                }
                continue;
            }
            session.st_mut().set_is_external(new_symbol, false);
            match new_symbol {
                SymbolKey::PythonPackage(p) => {
                    session.st_mut()[p].self_import = true;
                }
                SymbolKey::File(f) => {
                    session.st_mut()[f].self_import = true;
                },
                SymbolKey::JsFile(f) => {
                    session.st_mut()[f].self_import = true;
                    BuildScheduler::queue(session, new_symbol.unwrap_buildable_key());
                    continue;
                }
                SymbolKey::Module(_) => {}
                SymbolKey::Namespace(_) => continue, // A module became a namespace, due to __init__ deletion/renaming
                _ => {panic!("Unexpected symbol type: {:?}", new_symbol);}
            }
            if let SymbolKey::Module(m) = new_symbol {
                let name = session.st()[m].name.clone();
                session.sync_odoo.modules.insert(name, m.into());
            }
            BuildScheduler::queue(session, new_symbol.unwrap_buildable_key());
        }
    }

    /// Build the queued symbols. The invalidations requested by a build are applied before the next one, and
    /// queue again the symbols to rebuild (see `SymbolTable::invalidate`).
    pub fn process_rebuilds(session: &mut SessionInfo, no_validation: bool) -> bool {
        // a request answered inside a Find References (`SyncOdoo::yield_point`) is answered from
        // the current state: the queues and the `import_cache` are those of the rebuild it interrupted
        if session.sync_odoo.serving_inline {
            return true;
        }
        let had_work = Self::has_work_or_pending(session);
        let done = Self::defer_invalidations(session, |session| Self::process_rebuilds_impl(session, no_validation));
        // work is left: a rebuild was requested (interrupted, or built for a request), it goes on in the same progress
        let resumed = done && Self::has_work_or_pending(session) && session.has_delayed_rebuilds()
            && !session.sync_odoo.need_rebuild && !session.sync_odoo.terminate_rebuild.load(Ordering::SeqCst);
        crate::progress_reporter::rebuild_stopped(session, resumed);
        // an edited file that nothing is left to validate (not loaded, built too many times..), or a server that has to restart
        if !done || !Self::has_work(session) || session.sync_odoo.need_rebuild {
            FileInfo::release_all_diagnostics(session);
        }
        // pull diagnostics: the diagnostics of an open file changed, the client pulls them again
        if std::mem::take(&mut session.sync_odoo.diagnostics_refresh_pending) {
            let _ = session.send_request::<(), ()>(<lsp_types::request::WorkspaceDiagnosticRefresh as lsp_types::request::Request>::METHOD, ());
        }
        crate::core::odoo::SyncOdoo::watch_lint_configs(session);
        // the fields of a model that was built: the typed rows of the open JS files follow
        if had_work && done {
            crate::core::js_rows::sync(session);
        }
        done
    }

    /// Build everything queued, validation included, though other requests are waiting (they interrupt
    /// `process_rebuilds`): for a request that needs the dependencies the validation records.
    pub fn complete_rebuilds(session: &mut SessionInfo) {
        if session.sync_odoo.serving_inline {
            return;
        }
        // between two rebuilds (interrupted by a waiting request) is a safe point of the request
        while Self::process_rebuilds(session, false) && Self::has_work_or_pending(session)
            && !session.sync_odoo.need_rebuild && !session.sync_odoo.terminate_rebuild.load(Ordering::SeqCst)
            && !session.sync_odoo.is_request_cancelled()
            && crate::core::odoo::SyncOdoo::yield_point(session) == Yield::Continue {}
        if Self::has_work_or_pending(session) {
            session.request_delayed_rebuild();
        }
    }

    fn process_rebuilds_impl(session: &mut SessionInfo, no_validation: bool) -> bool {
        const MAX_REBUILDS: u8 = 3;
        session.sync_odoo.interrupt_rebuild.store(false, Ordering::SeqCst);
        if session.sync_odoo.watched_file_updates > MAX_WATCHED_FILES_UPDATES_BEFORE_RESTART {
            return false;
        }
        BuildScheduler::add_from_self_reload(session);
        session.sync_odoo.import_cache = Some(ImportCache::default());
        // invalidations requested by builds done out of this loop, for a request for example
        SymbolTable::apply_pending_invalidations(session);
        // a registration of the JS files changed: the files validated against that key
        if session.sync_odoo.state_init == InitState::ODOO_READY {
            crate::core::odoo::SyncOdoo::revalidate_key_users(session);
            crate::core::odoo::SyncOdoo::revalidate_component_users(session);
        }
        // how many times each was built in this rebuild: a file invalidated again by what is built after it is built
        // again, a few times (not forever, if two invalidate each other)
        let mut already_arch_rebuilt: HashMap<Tree, u8> = HashMap::default();
        let mut already_arch_eval_rebuilt: HashMap<Tree, u8> = HashMap::default();
        // the modules that a stopped request created and did not build are built first, in their
        // order: by the rebuild of a request that loads modules (Find References) and by the
        // background rebuild (which stops for a waiting request). Not before another request:
        // it is answered from the current state, as it is during a Find References.
        let pending_now = !no_validation || session.sync_odoo.request_yield.is_some();
        if !session.sync_odoo.need_rebuild && pending_now
            && !crate::core::odoo::SyncOdoo::build_pending_modules(session, !no_validation) {
            // stopped by the request (cancelled, documents changed, exit): silently; otherwise a
            // background rebuild interrupted by a waiting request
            if session.sync_odoo.request_abort.is_some() || session.sync_odoo.is_request_cancelled()
                || session.sync_odoo.terminate_rebuild.load(Ordering::SeqCst) {
                return Self::stop_for_request(session);
            }
            session.sync_odoo.interrupt_rebuild.store(false, Ordering::SeqCst);
            session.log_message(MessageType::INFO, S!("Rebuild interrupted"));
            session.request_delayed_rebuild();
            session.sync_odoo.import_cache = None;
            return true;
        }

        // the edited files are validated before the files that depend on them: the client waits for their diagnostics. Read
        // once, at the first validation: all are queued then. No validation needs another one (see `pop_item`).
        let mut edited: Option<std::vec::IntoIter<BuildableSymbolKey>> = None;
        //workdone progress
        let mut reporter = ProgressReporterRemaining::new();
        trace!("Starting rebuild: {:?} - {:?} - {:?} - {:?}", bs!(session).rebuild_arch.len(), bs!(session).rebuild_arch_eval.len(), Self::functions_queue_len(session), bs!(session).rebuild_validation.len());
        loop {
            // nothing is being built here: apply the invalidations requested by the previous build
            SymbolTable::apply_pending_invalidations(session);
            // the classes are built: before the validations, the files that call a method overridden now
            if !no_validation && !Self::has_builds(session) && CheckMethods::revalidate_users(session) {
                continue;
            }
            // the file that added fields may be gone, with nothing left to build
            if !no_validation && !Self::has_work(session) && RuntimeFields::settle(session) {
                continue;
            }
            // modules_scope = "dependencies", once everything is built: rebuild the files that waited
            // for a module, load the modules referenced by the workspace code and the `auto_install`
            // modules triggered by the modules created by this rebuild (a new dependency...), in the
            // same rebuild. Not in a rebuild for a request (no_validation): requests never load modules.
            if session.sync_odoo.need_rebuild
                || (!Self::has_work(session) && (no_validation || !crate::core::odoo::SyncOdoo::load_on_demand(session))) {
                break;
            }
            if DEBUG_THREADS {
                trace!("remains: {:?} - {:?} - {:?} - {:?}", bs!(session).rebuild_arch.len(), bs!(session).rebuild_arch_eval.len(), Self::functions_queue_len(session), bs!(session).rebuild_validation.len());
            }
            let queue_size = bs!(session).rebuild_arch.len() * 3 + bs!(session).rebuild_arch_eval.len() * 2 + Self::validation_queue_len(session);
            reporter.report_progress(session, queue_size);
            if session.sync_odoo.terminate_rebuild.load(Ordering::SeqCst){
                info!("Terminating rebuilds due to server shutdown");
                return false;
            }
            // the rebuild of a request (Find References...) stops at a safe point (cancelled, documents changed)
            if no_validation && crate::core::odoo::SyncOdoo::yield_point(session) == Yield::Abort {
                return Self::stop_for_request(session);
            }
            FileMgr::enforce_ast_budget(session);
            let sym = BuildScheduler::pop_item(session, BuildSteps::ARCH);
            if let Some(sym_key) = sym {
                if DEBUG_STEPS {
                    trace!("PROCESSING FROM ARCH - {}", session.st().debug_path(sym_key.into()));
                }
                let (tree, entry) = session.st().get_tree_and_entry(sym_key.into());
                let built = already_arch_rebuilt.entry(tree).or_default();
                if *built >= MAX_REBUILDS {
                    info!("Already arch rebuilt, skipping");
                    continue;
                }
                *built += 1;
                if let Some(python_buildable) = sym_key.as_python_buildable()
                && let Some(mut builder) = PythonArchBuilder::new(session.st(), entry, python_buildable) {
                    builder.load_arch(session);
                };
                continue;
            }
            let sym = BuildScheduler::pop_item(session, BuildSteps::ARCH_EVAL);
            if let Some(sym_key) = sym {
                if DEBUG_STEPS {
                    trace!("PROCESSING FROM ARCH_EVAL - {}", session.st().debug_path(sym_key.into()));
                }
                let (tree, entry) = session.st().get_tree_and_entry(sym_key.into());
                let built = already_arch_eval_rebuilt.entry(tree).or_default();
                if *built >= MAX_REBUILDS {
                    info!("Already arch eval rebuilt, skipping");
                    continue;
                }
                *built += 1;
                if let Some(python_buildable) = sym_key.as_python_buildable()
                && let Some(mut builder) = PythonArchEval::new(session.st(), entry, python_buildable) {
                    builder.eval_arch(session);
                };
                continue;
            }
            // a request is waiting: let it run. Not when building for a request (no_validation), as it needs the functions
            if !no_validation
            && session.sync_odoo.state_init == InitState::ODOO_READY
            && session.sync_odoo.interrupt_rebuild.load(Ordering::SeqCst) {
                session.sync_odoo.interrupt_rebuild.store(false, Ordering::SeqCst);
                session.log_message(MessageType::INFO, S!("Rebuild interrupted"));
                // what interrupts it (a cancelled request, the symbols of a document) may ask for no rebuild itself
                if Self::has_work(session) {
                    session.request_delayed_rebuild();
                }
                session.sync_odoo.import_cache = None;
                return true;
            }
            // functions are built even without validation: requests need them (instance attributes, return types...)
            if Self::build_one_function(session) {
                continue;
            }
            if no_validation {
                session.request_delayed_rebuild();
                break;
            }
            if RuntimeFields::settle(session) {
                continue;
            }
            let edited = edited.get_or_insert_with(|| Self::edited_files_to_validate(session).into_iter());
            let sym = edited.find(|symbol| session.st().is_key_valid(*symbol) && bs!(session).rebuild_validation.remove(symbol))
                .or_else(|| BuildScheduler::pop_item(session, BuildSteps::VALIDATION));
            if let Some(sym_key) = sym {
                if DEBUG_STEPS {
                    trace!("PROCESSING FROM VALIDATION - {}", session.st().debug_path(sym_key.into()));
                }
                let (_, entry) = session.st().get_tree_and_entry(sym_key.into());
                Self::validate(session, sym_key.into(), entry);
                continue;
            }
        }
        if session.sync_odoo.need_rebuild {
            session.log_message(MessageType::INFO, S!("Rebuild required. Resetting database on breaktime..."));
            info!("Odoo version change detected. OdooLS is restarting");
            session.send_notification(OdooNotification::RestartNeeded, ());
        }
        session.sync_odoo.import_cache = None;
        session.sync_odoo.watched_file_updates = 0;
        trace!("Leaving rebuild with remaining tasks: {:?} - {:?} - {:?} - {:?}", bs!(session).rebuild_arch.len(), bs!(session).rebuild_arch_eval.len(), Self::functions_queue_len(session), bs!(session).rebuild_validation.len());
        true
    }

    /// The request that runs the rebuild stopped at a safe point: as an interrupted rebuild, what is
    /// queued stays queued and is built later.
    fn stop_for_request(session: &mut SessionInfo) -> bool {
        if Self::has_work(session) || !session.sync_odoo.pending_modules.is_empty() {
            session.request_delayed_rebuild();
        }
        session.sync_odoo.import_cache = None;
        true
    }

    fn validate(session: &mut SessionInfo, sym_key: SymbolKey, entry: EntryPointKey) {
        match sym_key {
            SymbolKey::XmlFile(xml) => {
                let mut validator = XmlValidator::new(entry, xml, session.st(), session.ep_mgr());
                validator.validate(session);
            },
            SymbolKey::CsvFile(csv) => {
                let mut validator = CsvValidator::new();
                validator.validate(session, csv);
            },
            SymbolKey::JsFile(js) => {
                let mut validator = JsValidator::new(js);
                validator.validate(session);
            },
            _ => {
                if let Some(python_buildable) = sym_key.as_python_buildable() {
                    let mut validator = PythonValidator::new(session.st(), entry, python_buildable);
                    validator.validate(session);
                }
            }
        }
    }

    /// The member `name` of `class` is not found: a method of the class or of one of its bases that is not
    /// evaluated yet may assign it (`cls.partner = ...` in the `setUpClass` of a base class, read by the one of
    /// a subclass that is evaluated first). The methods whose text assigns an attribute of this name are built
    /// now, and no other: what a method out of the workspace evaluates to is not evaluated again when the
    /// models change, so it is built as late as possible. Returns true if one was evaluated.
    pub fn build_methods_assigning(session: &mut SessionInfo, class: ClassKey, name: &str) -> bool {
        let mut built = false;
        let mut visited: HashSet<ClassKey> = HashSet::default();
        let mut classes = vec![class];
        while let Some(class) = classes.pop() {
            if !visited.insert(class) {
                continue;
            }
            classes.extend(session.st()[class].bases.iter().filter_map(|base| base.upgrade(session.st())));
            let methods: Vec<FunctionKey> = session
                .st()
                .all_symbols(class.into())
                .into_iter()
                .filter_map(|symbol| match symbol {
                    SymbolKey::Function(function) => Some(function),
                    _ => None,
                })
                .filter(|&method| {
                    session.st().build_status(method.into(), BuildSteps::ARCH_EVAL) == BuildStatus::PENDING
                        && Self::assigns_attribute(session, method, name)
                })
                .collect();
            for method in methods {
                if session.st().is_key_valid(method) && session.st().ready_for_step(method.into(), BuildSteps::ARCH) {
                    Self::build_now(session, method, BuildSteps::ARCH);
                }
                if session.st().is_key_valid(method)
                    && session.st().ready_for_step(method.into(), BuildSteps::ARCH_EVAL)
                {
                    Self::build_now(session, method, BuildSteps::ARCH_EVAL);
                    built = true;
                }
            }
        }
        built
    }

    /// Whether the text of `function` holds `.name =`: an assignment to an attribute `name`.
    fn assigns_attribute(session: &SessionInfo, function: FunctionKey, name: &str) -> bool {
        let Some(file) = session.st().get_file(function.into()) else {
            return false;
        };
        let range = session.st()[function].range;
        let Some(info) = session.file_mgr().get_file_info(session.st().file_path(file)) else {
            return false;
        };
        let Some(document) = session.file_mgr()[info].text_document() else {
            return false;
        };
        let Some(text) = document.contents().get(range.start().to_usize()..range.end().to_usize()) else {
            return false;
        };
        let attribute = format!(".{name}");
        text.match_indices(&attribute).any(|(at, _)| {
            let rest = text[at + attribute.len()..].trim_start_matches([' ', '\t']);
            rest.starts_with('=') && !rest.starts_with("==")
        })
    }

    /* Ask for an immediate rebuild of the given symbol if possible.
     */
    pub fn build_now(session: &mut SessionInfo, symbol: impl Into<BuildableSymbolKey>, step: BuildSteps) {
        // prevents dependency cycles
        let mut visited = HashSet::default();
        let symbol = symbol.into();
        Self::defer_invalidations(session, |session| Self::build_now_impl(session, symbol, step, &mut visited))
    }

    /// Build the ARCH of `symbol` now, as Python runs a module an import reaches: what it imports is built when its
    /// import is read, not before (`build_now` builds them first, which runs a cycle of `*` imports backwards).
    pub fn build_arch_in_import_order(session: &mut SessionInfo, symbol: BuildableSymbolKey) {
        Self::defer_invalidations(session, |session| {
            if !session.st().ready_for_step(symbol, BuildSteps::ARCH) {
                return;
            }
            let entry_point = session.st().get_entry(symbol);
            if let Some(python_buildable) = symbol.as_python_buildable()
                && let Some(mut builder) = PythonArchBuilder::new(session.st(), entry_point, python_buildable) {
                    builder.load_arch(session);
                }
        })
    }

    /// Helper for build_now. Mutually recursive with build_now_dependencies.
    fn build_now_impl(session: &mut SessionInfo, symbol: BuildableSymbolKey, step: BuildSteps, visited: &mut HashSet<(BuildableSymbolKey, BuildSteps)>) {
        if !visited.insert((symbol, step)) {
            return; // already in the recursion chain — dep cycle
        }
        if DEBUG_REBUILD_NOW {
            if session.st().build_status(symbol, step) == BuildStatus::INVALID {
                panic!("Trying to build an invalid symbol: {}", session.st().debug_path(symbol.into()));
            }
            if session.st().build_status(symbol, step) == BuildStatus::IN_PROGRESS {
                error!("Trying to build a symbol that is already in progress: {}", session.st().debug_path(symbol.into()));
            }
        }
        if session.st().ready_for_step(symbol, step) {
            Self::build_now_dependencies(session, symbol, step, visited);
            let entry_point = session.st().get_entry(symbol);
            let function_build = matches!(symbol, BuildableSymbolKey::Function(_)) && step <= BuildSteps::ARCH_EVAL;
            if let BuildableSymbolKey::Function(function) = symbol && function_build {
                session.sync_odoo.functions_in_build.push(function);
            }
            if let Some(python_buildable) = symbol.as_python_buildable() {
                if step == BuildSteps::ARCH {
                    if let Some(mut builder) = PythonArchBuilder::new(session.st(), entry_point, python_buildable) {
                        builder.load_arch(session);
                    }
                } else if step == BuildSteps::ARCH_EVAL {
                    if let Some(mut builder) = PythonArchEval::new(session.st(), entry_point, python_buildable) {
                        builder.eval_arch(session);
                    };
                } else if step == BuildSteps::VALIDATION {
                    let mut validator = PythonValidator::new(session.st(), entry_point, python_buildable);
                    validator.validate(session);
                }
            }
            if function_build {
                session.sync_odoo.functions_in_build.pop();
            }
        } else if DEBUG_REBUILD_NOW {
            let current_step = session.st().get_current_build_step(symbol);
            error!("Trying to build a symbol that is not ready for step {:?}. Current step-status: {:?} - {:?}: {}",
            step,
            current_step,
            session.st().build_status(symbol, current_step),
            session.st().debug_path(symbol.into()));
        }
    }

    /// Helper for build_now. Mutually recursive with build_now_impl.
    fn build_now_dependencies(session: &mut SessionInfo, symbol: BuildableSymbolKey, step: BuildSteps, visited: &mut HashSet<(BuildableSymbolKey, BuildSteps)>) {
        let Some(source_file) = symbol.as_source_file_key() else {
            return;
        };
        for step_to_build in 0..2 {
            let step_to_build = BuildSteps::from(step_to_build);
            let all_dep = session.st().get_all_dependencies(source_file, step_to_build);
            let mut build_queue = vec![];
            for (index, dep_set) in all_dep.iter().enumerate() {
                let dep_step = match index {
                    0 => BuildSteps::ARCH,
                    1 => BuildSteps::ARCH_EVAL,
                    _ => panic!("Unexpected step index"),
                };
                for dep in dep_set.iter_valid(session.st()) {
                    build_queue.push((dep, dep_step));
                }
            }
            for (dep, dep_step) in build_queue {
                Self::build_now_impl(session, dep.into(), dep_step, visited);
            }
            if step_to_build == step {
                break;
            }
        }
    }
}
