//! On-disk index of the Odoo modules found in the addons paths.
//!
//! For every module directory it records what the server needs to know about a module
//! *without loading it*: its manifest dependencies, its `auto_install` rule, the models it
//! declares (`_name = "..."` in a class body) and, for every model class, the model it is a
//! part of, the parent models it adds and the names of its members. It is persisted in a
//! cache directory and revalidated per module from file sizes and modification times, so
//! after the first run only changed modules are scanned again.
//!
//! It serves `modules_scope = "dependencies"`:
//! * computing the dependency closure of the workspace modules, so that only those modules
//!   are loaded in memory (see `SyncOdoo::build_modules`);
//! * telling which module that is not loaded provides a model, or a member of a model, that
//!   the workspace code references, so that this module is loaded before the reference is
//!   reported (see `SyncOdoo::defer_to_unloaded`). The index only says *which* module to
//!   load: the diagnostics are computed by the validators on the loaded symbols.
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ruff_python_ast::{Expr, Stmt};
use rustc_hash::FxHasher;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::core::pre_parser::SKIPPED_DIRS;
use crate::core::python_env::write_atomic;

/// Bump when the format or the scanning rules change: older cache files are ignored.
/// 4: model parts with their members, chained `_name = _description = ...`, `countries` flag.
/// 5: `_name`/`_inherit` constants, `_inherits` parents, template names.
/// 6: an element with `t-inherit-mode="extension"` declares no template name.
/// 7: the modules that the Python files import (`odoo.addons.<module>`).
/// 8: the directories that `odoo.addons.<module>` of a constant resolved to (`import_targets`).
pub const INDEX_FORMAT_VERSION: u32 = 8;
/// Index files not used for this long are removed from the cache directory.
const CACHE_MAX_AGE: Duration = Duration::from_secs(60 * 24 * 3600);
/// At most this many index files are kept (the most recently used), one per set of addons paths.
const CACHE_MAX_FILES: usize = 16;
/// A temporary file older than this is left by a server that stopped while writing.
const TMP_MAX_AGE: Duration = Duration::from_secs(3600);
/// When a module is installed automatically (Odoo `auto_install`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AutoInstall {
    #[default]
    No,
    /// `auto_install: True`: as soon as all of `depends` are installed.
    AllDepends,
    /// `auto_install: [...]`: as soon as these modules are installed.
    Modules(Vec<String>),
}

/// A model declared with `_name` in a module: where, so that a model of a module that is
/// not loaded can still be listed (workspace symbols) and opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedModel {
    pub name: String,
    /// Absolute path of the Python file.
    pub file: String,
    /// 0-based line of the class that declares it.
    pub line: u32,
}

/// A model class of a module (`_name` and/or `_inherit`): the model it belongs to, the other
/// models it inherits from, and the names defined in its body (fields, methods, attributes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelPart {
    pub model: String,
    /// `_inherit` names other than `model`: their members become members of `model`.
    pub parents: Vec<String>,
    pub members: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleIndexEntry {
    pub name: String,
    pub path: String,
    pub depends: Vec<String>,
    pub auto_install: AutoInstall,
    /// The manifest has a non-empty `countries` list (a localization).
    pub countries: bool,
    /// Models declared with `_name` in the module's Python files.
    pub models: Vec<IndexedModel>,
    /// Model classes of the module. Moved to [`ModuleIndex::parts`] once loaded in memory.
    parts: Vec<ModelPart>,
    /// Fingerprint of the module's Python files and manifest (paths, sizes, mtimes).
    signature: u64,
    /// Files outside the module's own Python files that a `_name`/`_inherit` constant was read
    /// from (`from odoo.addons.other.consts import NAME`), and their fingerprint: a change
    /// there rescans the module.
    #[serde(default)]
    extra_files: Vec<String>,
    #[serde(default)]
    extra_signature: u64,
    /// The template names (`t-name`) of the module's XML files (data and `static/`), extensions aside.
    #[serde(default)]
    pub templates: Vec<String>,
    /// The other modules that the module's Python files name as `odoo.addons.<module>` (an
    /// import, a patch target...), sorted.
    #[serde(default)]
    pub imports: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct IndexFile {
    version: u32,
    /// Keyed by module path.
    modules: BTreeMap<String, ModuleIndexEntry>,
    /// Keyed by module path: the modules `odoo.addons.<module>` of the imports followed for a
    /// constant, and the directory each resolved to (`None`: not found). A module that appears,
    /// disappears or is shadowed rescans the entry.
    #[serde(default)]
    import_targets: BTreeMap<String, ImportTargets>,
}

type ImportTargets = BTreeMap<String, Option<String>>;

/// Whether `targets` still resolve to the same directories in `dirs`.
fn targets_hold(targets: &ImportTargets, dirs: &HashMap<String, PathBuf>) -> bool {
    targets
        .iter()
        .all(|(module, dir)| dirs.get(module).map(|d| path_key(d)) == *dir)
}

/// Just the version of a cache file, to tell an older format from a corrupt file.
#[derive(Deserialize)]
struct IndexFileVersion {
    version: u32,
}

/// State of the cache file when the index was loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CacheState {
    /// No cache directory: the index is not persisted.
    #[default]
    Disabled,
    Missing,
    /// Not readable as an index file (truncated, garbage...).
    Corrupt,
    /// Written with another [`INDEX_FORMAT_VERSION`].
    OtherVersion,
    Valid,
}

/// What [`ModuleIndex::load_or_build`] did.
#[derive(Debug, Clone, Default)]
pub struct LoadReport {
    /// Modules scanned (not taken from the cache).
    pub scanned: usize,
    pub cache: CacheState,
    /// The cache file was (re)written.
    pub written: bool,
    /// Old files removed from the cache directory (see `prune_cache_dir`).
    pub pruned: usize,
}

/// A model part of a module, in memory.
#[derive(Debug, Clone)]
struct PartRef {
    module: String,
    parents: Vec<String>,
    members: HashSet<String>,
}

#[derive(Debug, Default, Clone)]
pub struct ModuleIndex {
    /// Keyed by module (directory) name; the first addons path wins, as in Odoo.
    by_name: HashMap<String, ModuleIndexEntry>,
    by_model: HashMap<String, Vec<String>>,
    /// Template name -> the modules declaring it.
    by_template: HashMap<String, Vec<String>>,
    /// Model parts, keyed by model name.
    parts: HashMap<String, Vec<PartRef>>,
    /// Keyed by module name: the `odoo.addons.<module>` targets its constants followed (see `IndexFile`).
    import_targets: HashMap<String, ImportTargets>,
    /// Where it is persisted, if anywhere.
    cache_path: Option<PathBuf>,
    report: LoadReport,
}

impl ModuleIndex {
    /// Load the index for `addons_paths` from its file in `cache_dir`, rescanning the modules
    /// whose files changed, and write it back if anything changed. `None`: not persisted.
    pub fn load_or_build(addons_paths: &[PathBuf], cache_dir: Option<&Path>) -> Self {
        let cache_path = cache_dir.map(|dir| cache_file_for(addons_paths, dir));
        let mut report = LoadReport::default();
        let mut cached = match &cache_path {
            None => IndexFile::default(),
            Some(path) => {
                let (file, state) = read_index_file(path);
                report.cache = state;
                file
            }
        };
        let mut module_dirs = vec![];
        let mut seen_paths = HashSet::new();
        for addons_path in addons_paths.iter().filter(|p| seen_paths.insert(p.as_path())) {
            let Ok(entries) = fs::read_dir(addons_path) else {
                continue;
            };
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .map(|e| e.path())
                .filter(|p| p.join("__manifest__.py").is_file())
                .collect();
            dirs.sort();
            module_dirs.extend(dirs);
        }
        let dirs = module_dirs_by_name(&module_dirs);
        // Fingerprint every module, rescan the ones that changed (in parallel).
        let signatures: Vec<(PathBuf, u64)> = par_filter_map(&module_dirs, |d| Some((d.clone(), module_signature(d))));
        let to_scan: Vec<(PathBuf, u64)> = signatures
            .iter()
            .filter(|(dir, sig)| {
                cached
                    .modules
                    .get(&path_key(dir))
                    .is_none_or(|e| e.signature != *sig || files_signature(&e.extra_files) != e.extra_signature)
                    || cached
                        .import_targets
                        .get(&path_key(dir))
                        .is_some_and(|targets| !targets_hold(targets, &dirs))
            })
            .cloned()
            .collect();
        report.scanned = to_scan.len();
        let rescanned = scan_modules_parallel(&to_scan, &dirs);
        let changed =
            !rescanned.is_empty() || cached.modules.len() != module_dirs.len() || report.cache != CacheState::Valid;
        for (entry, targets) in rescanned {
            if targets.is_empty() {
                cached.import_targets.remove(&entry.path);
            } else {
                cached.import_targets.insert(entry.path.clone(), targets);
            }
            cached.modules.insert(entry.path.clone(), entry);
        }
        let present: HashSet<String> = module_dirs.iter().map(|d| path_key(d)).collect();
        cached.modules.retain(|path, _| present.contains(path));
        cached.import_targets.retain(|path, _| present.contains(path));
        if changed && let Some(cache_path) = &cache_path {
            cached.version = INDEX_FORMAT_VERSION;
            report.written = write_index_file(cache_path, &cached);
        }
        if let Some(cache_path) = &cache_path {
            // An unchanged file is not rewritten: its modification time tells when it was used.
            if !report.written {
                let _ = fs::File::options()
                    .append(true)
                    .open(cache_path)
                    .and_then(|f| f.set_modified(SystemTime::now()));
            }
            report.pruned = prune_cache_dir(cache_path);
            if report.pruned > 0 {
                info!("Module index: removed {} old cache file(s)", report.pruned);
            }
        }
        info!(
            "Module index: {} modules, {} rescanned",
            module_dirs.len(),
            to_scan.len()
        );
        let mut index = ModuleIndex {
            cache_path,
            report,
            ..Default::default()
        };
        // Keep the addons-path order: the first module of a given name wins.
        for dir in &module_dirs {
            if let Some(entry) = cached.modules.remove(&path_key(dir))
                && !index.by_name.contains_key(&entry.name)
            {
                if let Some(targets) = cached.import_targets.remove(&entry.path) {
                    index.import_targets.insert(entry.name.clone(), targets);
                }
                index.insert_entry(entry);
            }
        }
        index
    }

    fn insert_entry(&mut self, mut entry: ModuleIndexEntry) {
        for template in &entry.templates {
            let modules = self.by_template.entry(template.clone()).or_default();
            if !modules.contains(&entry.name) {
                modules.push(entry.name.clone());
            }
        }
        for model in &entry.models {
            let modules = self.by_model.entry(model.name.clone()).or_default();
            if !modules.contains(&entry.name) {
                modules.push(entry.name.clone());
            }
        }
        for part in std::mem::take(&mut entry.parts) {
            self.parts.entry(part.model).or_default().push(PartRef {
                module: entry.name.clone(),
                parents: part.parents,
                members: part.members.into_iter().collect(),
            });
        }
        self.by_name.insert(entry.name.clone(), entry);
    }

    fn remove_entry(&mut self, name: &str) -> Option<ModuleIndexEntry> {
        let entry = self.by_name.remove(name)?;
        self.import_targets.remove(name);
        for template in &entry.templates {
            if let Some(modules) = self.by_template.get_mut(template) {
                modules.retain(|m| m != name);
                if modules.is_empty() {
                    self.by_template.remove(template);
                }
            }
        }
        for model in &entry.models {
            if let Some(modules) = self.by_model.get_mut(&model.name) {
                modules.retain(|m| m != name);
                if modules.is_empty() {
                    self.by_model.remove(&model.name);
                }
            }
        }
        self.parts.retain(|_, parts| {
            parts.retain(|p| p.module != name);
            !parts.is_empty()
        });
        Some(entry)
    }

    /// Drop the entry of the module `name`, so that a module of another addons path can take the name.
    pub fn forget_module(&mut self, name: &str) {
        self.remove_entry(name);
        self.rescan_dependents(name);
    }

    /// Scan the module directory `dir` again (it was created or changed while the server runs),
    /// or forget it if it is no longer a module. Returns its new entry. A module whose files did
    /// not change is not scanned: a checkout sends one event per file. The cache file is not
    /// rewritten: the next start revalidates the module from its signature anyway.
    pub fn refresh_module(&mut self, dir: &Path) -> Option<&ModuleIndexEntry> {
        let name = dir.file_name()?.to_str()?.to_string();
        let key = path_key(dir);
        if let Some(existing) = self.by_name.get(&name)
            && existing.path != key
            && Path::new(&existing.path).join("__manifest__.py").is_file()
        {
            return None; // another addons path holds the name, and comes first
        }
        if !dir.join("__manifest__.py").is_file() {
            if self.by_name.get(&name).is_some_and(|e| e.path == key) {
                self.remove_entry(&name);
                self.rescan_dependents(&name);
            }
            return None;
        }
        let signature = module_signature(dir);
        if self.by_name.get(&name).is_some_and(|e| {
            e.path == key && e.signature == signature && e.extra_signature == files_signature(&e.extra_files)
        }) {
            return self.by_name.get(&name);
        }
        let mut dirs: HashMap<String, PathBuf> = self
            .by_name
            .values()
            .map(|e| (e.name.clone(), PathBuf::from(&e.path)))
            .collect();
        dirs.insert(name.clone(), dir.to_path_buf());
        let (entry, targets) = scan_module(dir, signature, &dirs)?;
        self.remove_entry(&name);
        self.insert_entry(entry);
        if !targets.is_empty() {
            self.import_targets.insert(name.clone(), targets);
        }
        self.rescan_dependents(&name);
        self.by_name.get(&name)
    }

    /// Scan again the modules whose constants followed `odoo.addons.<name>` and whose recorded
    /// target no longer matches where `name` resolves now (it appeared, disappeared or was shadowed).
    fn rescan_dependents(&mut self, name: &str) {
        let stale: Vec<String> = self
            .import_targets
            .iter()
            .filter(|(owner, targets)| owner.as_str() != name && targets.contains_key(name))
            .map(|(owner, _)| owner.clone())
            .collect();
        if stale.is_empty() {
            return;
        }
        let dirs: HashMap<String, PathBuf> = self
            .by_name
            .values()
            .map(|e| (e.name.clone(), PathBuf::from(&e.path)))
            .collect();
        for owner in stale {
            if self.import_targets.get(&owner).is_some_and(|t| targets_hold(t, &dirs)) {
                continue;
            }
            let Some(dir) = self.by_name.get(&owner).map(|e| PathBuf::from(&e.path)) else {
                continue;
            };
            let Some((entry, targets)) = scan_module(&dir, module_signature(&dir), &dirs) else {
                continue;
            };
            self.remove_entry(&owner);
            self.insert_entry(entry);
            if !targets.is_empty() {
                self.import_targets.insert(owner, targets);
            }
        }
    }

    /// The file the index is persisted to, if any.
    pub fn cache_file(&self) -> Option<&Path> {
        self.cache_path.as_deref()
    }

    /// What the last [`ModuleIndex::load_or_build`] did.
    pub fn load_report(&self) -> &LoadReport {
        &self.report
    }

    pub fn iter(&self) -> impl Iterator<Item = &ModuleIndexEntry> {
        self.by_name.values()
    }

    pub fn get(&self, module: &str) -> Option<&ModuleIndexEntry> {
        self.by_name.get(module)
    }

    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    /// Modules that declare `model` with `_name`, loaded or not.
    pub fn modules_declaring_model(&self, model: &str) -> &[String] {
        self.by_model.get(model).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Modules that have a model class adding `member` to `model`, loaded or not: a class of
    /// `model` (or of a model it inherits from: `_inherit`, `_inherits`, and `base`, which every
    /// model inherits) that defines it, or that links such a model to `model` (`_inherit =
    /// ['model', 'mixin']`). Sorted. A superset of what the loaded symbols would resolve, as
    /// the index does not know which files are imported.
    pub fn modules_adding_member(&self, model: &str, member: &str) -> Vec<String> {
        // the models reachable from `model`
        let mut reachable: Vec<&str> = vec![];
        let mut queue: VecDeque<&str> = VecDeque::from([model, "base"]);
        while let Some(current) = queue.pop_front() {
            if reachable.contains(&current) {
                continue;
            }
            reachable.push(current);
            for part in self.parts.get(current).into_iter().flatten() {
                queue.extend(part.parents.iter().map(String::as_str));
            }
        }
        let parts_of = |m: &str| self.parts.get(m).into_iter().flatten();
        // the models whose members include `member`: defined in a part, or inherited (fixpoint)
        let mut providing: HashSet<&str> = reachable
            .iter()
            .copied()
            .filter(|m| parts_of(m).any(|p| p.members.contains(member)))
            .collect();
        // (`base` is not followed here: what it adds is added to every model, by the modules of `base`)
        loop {
            let more: Vec<&str> = reachable
                .iter()
                .copied()
                .filter(|m| !providing.contains(m))
                .filter(|m| {
                    parts_of(m).any(|p| p.parents.iter().any(|q| *q != "base" && providing.contains(q.as_str())))
                })
                .collect();
            if more.is_empty() {
                break;
            }
            providing.extend(more);
        }
        let mut modules: Vec<String> = reachable
            .iter()
            .flat_map(|m| parts_of(m))
            .filter(|p| {
                p.members.contains(member) || p.parents.iter().any(|q| *q != "base" && providing.contains(q.as_str()))
            })
            .map(|p| p.module.clone())
            .collect();
        modules.sort();
        modules.dedup();
        modules
    }

    /// Modules that have a model class defining `member` for `model` or for a model that inherits it (`base`: every
    /// model), loaded or not, and those whose classes make such a model inherit it. Also those that define it for another
    /// parent of such a model, and link this parent; a parent that no module declares may define it. Sorted. A superset
    /// of what the loaded symbols would resolve, as in `modules_adding_member`: `_inherits` counts as `_inherit`, and the
    /// order of the parents is not known.
    pub fn modules_overriding_member(&self, model: &str, member: &str) -> Vec<String> {
        let parts_of = |m: &str| self.parts.get(m).into_iter().flatten();
        let mut heirs: HashSet<&str> = HashSet::from([model]);
        if model == "base" {
            heirs.extend(self.parts.keys().map(String::as_str));
        }
        loop {
            let more: Vec<&str> = self
                .parts
                .iter()
                .filter(|(m, parts)| {
                    !heirs.contains(m.as_str()) && parts.iter().any(|p| p.parents.iter().any(|q| heirs.contains(q.as_str())))
                })
                .map(|(m, _)| m.as_str())
                .collect();
            if more.is_empty() {
                break;
            }
            heirs.extend(more);
        }
        // the other models that have it (not `base`: every model comes before it), and those that are not known
        let parents = self.parts.values().flatten().flat_map(|p| &p.parents).map(String::as_str);
        let mut others: HashSet<&str> = parents.filter(|q| *q != "base" && self.modules_declaring_model(q).is_empty()).collect();
        loop {
            let more: Vec<&str> = self
                .parts
                .iter()
                .filter(|(m, _)| *m != "base" && !heirs.contains(m.as_str()) && !others.contains(m.as_str()))
                .filter(|(_, parts)| parts.iter().any(|p| p.members.contains(member) || p.parents.iter().any(|q| others.contains(q.as_str()))))
                .map(|(m, _)| m.as_str())
                .collect();
            if more.is_empty() {
                break;
            }
            others.extend(more);
        }
        // the heirs that define it or have such a parent, and what they inherit `model` or the member through
        let mut leading: HashSet<&str> = HashSet::new();
        let mut queue: VecDeque<&str> = heirs
            .iter()
            .copied()
            .filter(|m| parts_of(m).any(|p| p.members.contains(member) || p.parents.iter().any(|q| others.contains(q.as_str()))))
            .collect();
        while let Some(current) = queue.pop_front() {
            if leading.insert(current) {
                let parents = parts_of(current).flat_map(|p| &p.parents).map(String::as_str);
                queue.extend(parents.filter(|q| heirs.contains(q) || others.contains(q)));
            }
        }
        let mut modules: Vec<String> = leading
            .iter()
            .flat_map(|m| parts_of(m))
            // (every model inherits `base` without a class that says it)
            .filter(|p| p.members.contains(member) || (model != "base" && p.parents.iter().any(|q| leading.contains(q.as_str()))))
            .map(|p| p.module.clone())
            .collect();
        modules.sort();
        modules.dedup();
        modules
    }

    /// Modules whose Python files import `module` (`odoo.addons.<module>`), or import a module that does.
    pub fn modules_importing(&self, module: &str) -> Vec<String> {
        let mut reached: Vec<&str> = vec![module];
        let mut next = 0;
        while next < reached.len() {
            let current = reached[next];
            next += 1;
            let importing = self.by_name.values().filter(|e| e.imports.iter().any(|m| m == current)).map(|e| e.name.as_str());
            let more: Vec<&str> = importing.filter(|name| !reached.contains(name)).collect();
            reached.extend(more);
        }
        reached[1..].iter().map(|name| name.to_string()).collect()
    }

    /// Modules whose XML files declare the template `name`, loaded or not.
    pub fn modules_declaring_template(&self, name: &str) -> &[String] {
        self.by_template.get(name).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// The templates a module declares.
    pub fn templates_of_module(&self, module: &str) -> Vec<String> {
        self.by_name
            .get(module)
            .map(|e| e.templates.clone())
            .unwrap_or_default()
    }

    /// Every model declared in the index, with the modules that declare it.
    pub fn models(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.by_model
            .iter()
            .map(|(model, modules)| (model.as_str(), modules.as_slice()))
    }

    /// The models a module has a class for (declared or inherited).
    pub fn models_of_module(&self, module: &str) -> Vec<String> {
        let mut models: Vec<String> = self
            .parts
            .iter()
            .filter(|(_, parts)| parts.iter().any(|p| p.module == module))
            .map(|(model, _)| model.clone())
            .collect();
        models.sort();
        models
    }

    /// The module that contains `path` (a file or directory), if it is one of the index.
    /// Paths are compared canonically: the editor may open a file through a symlink.
    pub fn module_of_path(&self, path: &Path) -> Option<&ModuleIndexEntry> {
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        path.ancestors().find_map(|dir| {
            let entry = self.by_name.get(dir.file_name()?.to_str()?)?;
            let entry_path = Path::new(&entry.path);
            (entry_path == dir || fs::canonicalize(entry_path).is_ok_and(|p| p == dir)).then_some(entry)
        })
    }

    /// The modules among `names` with a Python, XML or CSV file (not in `static/`, `i18n`,
    /// `node_modules`, dot directories) that holds one of `needles`, as a whole word with
    /// `whole_words` (`spells_word`), or with `js` a JS or XML file (the frontend: `static/`, not
    /// `static/lib`), read from disk now, in parallel. Sorted.
    pub fn modules_mentioning(&self, names: &[String], needles: &[String], js: bool, whole_words: bool) -> Vec<String> {
        let dirs: Vec<(String, PathBuf)> = names
            .iter()
            .filter_map(|n| self.by_name.get(n).map(|e| (e.name.clone(), PathBuf::from(&e.path))))
            .collect();
        if dirs.is_empty() || needles.is_empty() {
            return vec![];
        }
        let mentions = |dir: &Path| -> bool {
            let enter = |parent: &Path, name: &str| (js || name != "static") && may_hold_templates(parent, name);
            walk_files(dir, enter, |file| {
                file.extension().is_some_and(|x| {
                    if js {
                        x == "js" || x == "xml"
                    } else {
                        x == "py" || x == "xml" || x == "csv"
                    }
                }) && fs::read_to_string(&file).is_ok_and(|text| {
                    needles.iter().any(|n| match whole_words {
                        true => spells_word(&text, n),
                        false => text.contains(n.as_str()),
                    })
                })
            })
        };
        let mut found = par_filter_map(&dirs, |(name, dir)| mentions(dir).then(|| name.clone()));
        found.sort();
        found
    }

    /// The JS files of the modules `names` (outside `static/lib`) whose text holds every one of `needles`, each given to
    /// `f` with its module and path; in up to 8 threads, the results in no particular order. The text of a file is
    /// dropped after `f`.
    pub fn map_js_files<R: Send>(&self, names: &[String], needles: &[&str], f: impl Fn(&str, &Path, &str) -> Option<R> + Sync) -> Vec<R> {
        let dirs: Vec<(String, PathBuf)> = names.iter().filter_map(|n| self.by_name.get(n).map(|e| (e.name.clone(), PathBuf::from(&e.path)))).collect();
        let f = &f;
        let per_module = par_filter_map(&dirs, |(name, dir)| {
            let mut out = vec![];
            walk_files(dir, may_hold_templates, |file| {
                if file.extension().is_some_and(|x| x == "js")
                    && let Ok(text) = fs::read_to_string(&file)
                    && needles.iter().all(|n| text.contains(n))
                    && let Some(found) = f(name, &file, &text)
                {
                    out.push(found);
                }
                false
            });
            (!out.is_empty()).then_some(out)
        });
        per_module.into_iter().flatten().collect()
    }

    /// The modules whose code can use what the modules `targets` define: those that depend on
    /// one of them (transitively) or whose Python files import one of them (`imports`), and
    /// the modules that reach these in the same way. The targets are included.
    pub fn modules_reaching(&self, targets: &HashSet<String>) -> HashSet<String> {
        let mut reaching: HashSet<String> = targets.clone();
        loop {
            let more: Vec<String> = self
                .by_name
                .values()
                .filter(|e| !reaching.contains(&e.name))
                .filter(|e| e.depends.iter().chain(e.imports.iter()).any(|m| reaching.contains(m)))
                .map(|e| e.name.clone())
                .collect();
            if more.is_empty() {
                return reaching;
            }
            reaching.extend(more);
        }
    }

    /// The modules Odoo would install for `roots`: their transitive dependencies, plus the
    /// `auto_install` modules that this set triggers (repeated until stable). `base` is
    /// always included. Unknown names are ignored. With `skip_country_specific` (Odoo 18.0 and
    /// later), the `auto_install` of a localization (`countries` in its manifest) is not
    /// followed: Odoo installs it only for a company of one of these countries.
    pub fn install_closure<'a>(
        &self,
        roots: impl IntoIterator<Item = &'a str>,
        skip_country_specific: bool,
    ) -> HashSet<String> {
        self.install_closure_with(roots, skip_country_specific, |_| None)
    }

    /// [`ModuleIndex::install_closure`], with the dependencies `depends_of` gives for a module
    /// instead of those of the index (the manifest of a loaded module, as the editor has it).
    pub fn install_closure_with<'a>(
        &self,
        roots: impl IntoIterator<Item = &'a str>,
        skip_country_specific: bool,
        depends_of: impl Fn(&str) -> Option<Vec<String>>,
    ) -> HashSet<String> {
        let mut closure: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<String> = roots.into_iter().map(str::to_string).collect();
        queue.push_back("base".to_string());
        loop {
            while let Some(name) = queue.pop_front() {
                if closure.contains(&name) {
                    continue;
                }
                let Some(entry) = self.by_name.get(&name) else { continue };
                match depends_of(&name) {
                    Some(depends) => queue.extend(depends),
                    None => queue.extend(entry.depends.iter().cloned()),
                }
                closure.insert(name);
            }
            // auto_install modules whose trigger is now satisfied
            let mut added = false;
            for entry in self.by_name.values() {
                if closure.contains(&entry.name) || (skip_country_specific && entry.countries) {
                    continue;
                }
                let triggers: &[String] = match &entry.auto_install {
                    AutoInstall::No => continue,
                    AutoInstall::AllDepends => &entry.depends,
                    AutoInstall::Modules(m) => m,
                };
                if triggers.iter().all(|t| closure.contains(t)) {
                    queue.push_back(entry.name.clone());
                    added = true;
                }
            }
            if !added {
                return closure;
            }
        }
    }
}

/// The default cache directory of the index files.
pub fn default_cache_dir() -> Option<PathBuf> {
    crate::utils::odoo_ls_cache_dir("module-index")
}

/// Whether `path` is in the temporary directory (tests, throwaway checkouts).
pub fn is_temporary(path: &Path) -> bool {
    let temp = std::env::temp_dir();
    let temp = fs::canonicalize(&temp).unwrap_or(temp);
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .starts_with(temp)
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

fn cache_file_for(addons_paths: &[PathBuf], cache_dir: &Path) -> PathBuf {
    let mut hasher = FxHasher::default();
    for p in addons_paths {
        p.hash(&mut hasher);
    }
    cache_dir.join(format!("{:016x}.json", hasher.finish()))
}

/// `<16 hex digits>.json` (an index file) or `<16 hex digits>.tmp<pid>` (a file being written).
fn cache_file_kind(name: &str) -> Option<bool> {
    let (stem, ext) = name.split_once('.')?;
    if stem.len() != 16 || !stem.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match ext {
        "json" => Some(true),
        _ => ext
            .strip_prefix("tmp")
            .filter(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
            .map(|_| false),
    }
}

/// Removes, in the directory of `current`, the index files not used for `CACHE_MAX_AGE` or
/// beyond the `CACHE_MAX_FILES` most recent ones, and the temporary files older than
/// `TMP_MAX_AGE`. Only files named like ours are touched, `current` is kept, and every error is
/// ignored (another server may prune or write at the same time). Returns how many were removed.
fn prune_cache_dir(current: &Path) -> usize {
    let Some(dir) = current.parent() else { return 0 };
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    let now = SystemTime::now();
    let age = |modified: SystemTime| now.duration_since(modified).unwrap_or_default();
    let mut removed = 0;
    let mut index_files = vec![];
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(is_index) = path.file_name().and_then(|n| n.to_str()).and_then(cache_file_kind) else {
            continue;
        };
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if !is_index {
            if age(modified) > TMP_MAX_AGE && fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        } else if path != current {
            index_files.push((modified, path));
        }
    }
    // the most recent first; `current` counts as one of the kept files
    index_files.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (rank, (modified, path)) in index_files.iter().enumerate() {
        if (rank + 1 >= CACHE_MAX_FILES || age(*modified) > CACHE_MAX_AGE) && fs::remove_file(path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn read_index_file(path: &Path) -> (IndexFile, CacheState) {
    let Ok(bytes) = fs::read(path) else {
        return (IndexFile::default(), CacheState::Missing);
    };
    match serde_json::from_slice::<IndexFile>(&bytes) {
        Ok(file) if file.version == INDEX_FORMAT_VERSION => (file, CacheState::Valid),
        Ok(_) => (IndexFile::default(), CacheState::OtherVersion),
        // an older format may not deserialize as the current one
        Err(_) => match serde_json::from_slice::<IndexFileVersion>(&bytes) {
            Ok(v) if v.version != INDEX_FORMAT_VERSION => (IndexFile::default(), CacheState::OtherVersion),
            _ => (IndexFile::default(), CacheState::Corrupt),
        },
    }
}

/// Write then rename, so that a concurrent server never reads a partial file. Returns true
/// if the file was written.
fn write_index_file(cache_path: &Path, file: &IndexFile) -> bool {
    if let Some(parent) = cache_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let result = serde_json::to_vec(file)
        .map_err(std::io::Error::other)
        .and_then(|bytes| write_atomic(cache_path, &bytes));
    match result {
        Ok(()) => true,
        Err(err) => {
            warn!("Unable to write the module index to {}: {err}", cache_path.display());
            false
        }
    }
}

/// Whether `text` holds `needle` as a whole word: not inside a longer identifier (`vat` in
/// `private`). An end of the needle that is no identifier character matches anywhere.
fn spells_word(text: &str, needle: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let (Some(first), Some(last)) = (needle.chars().next(), needle.chars().next_back()) else {
        return false;
    };
    text.match_indices(needle).any(|(at, _)| {
        !(is_word(first) && text[..at].chars().next_back().is_some_and(is_word))
            && !(is_word(last) && text[at + needle.len()..].chars().next().is_some_and(is_word))
    })
}

/// Calls `found` with the files of `dir` and of the directories below it that `enter` accepts
/// (the parent and the name; dot directories are never entered) until it returns true: whether
/// it did.
fn walk_files(dir: &Path, enter: impl Fn(&Path, &str) -> bool, mut found: impl FnMut(PathBuf) -> bool) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                let name = e.file_name();
                let name = name.to_string_lossy();
                if !name.starts_with('.') && enter(&d, &name) {
                    stack.push(e.path());
                }
            } else if found(e.path()) {
                return true;
            }
        }
    }
    false
}

/// The Python files of the module in `dir`, outside `static`, `i18n` and the hidden directories
pub fn python_files(dir: &Path) -> Vec<PathBuf> {
    files_with_extension(dir, "py", |_, name| !matches!(name, "static" | "i18n" | "node_modules"))
}

/// The JS files of the module in `dir`, outside `lib`, `node_modules` and `i18n`
pub fn javascript_files(dir: &Path) -> Vec<PathBuf> {
    files_with_extension(dir, "js", |_, name| !matches!(name, "lib" | "i18n" | "node_modules"))
}

/// The files of `dir` with the extension `extension`, in the directories `enter` accepts
/// (`walk_files`), sorted.
fn files_with_extension(dir: &Path, extension: &str, enter: impl Fn(&Path, &str) -> bool) -> Vec<PathBuf> {
    let mut out = vec![];
    walk_files(dir, enter, |file| {
        if file.extension().is_some_and(|x| x == extension) {
            out.push(file);
        }
        false
    });
    out.sort();
    out
}

/// Whether the directory `name` of `parent` may hold XML templates: not `static/lib`,
/// `node_modules`, `i18n` or bytecode.
fn may_hold_templates(parent: &Path, name: &str) -> bool {
    !["__pycache__", "node_modules", "i18n"].contains(&name)
        && !(name == "lib" && parent.file_name().is_some_and(|n| n == "static"))
}

/// Walk the module's Python files (same skip rules as the scan) and the manifest.
fn module_py_files(dir: &Path) -> Vec<PathBuf> {
    files_with_extension(dir, "py", |_, name| !SKIPPED_DIRS.contains(&name))
}

/// The XML files of a module that may declare templates: data files and `static/`
/// (`may_hold_templates`, no dot directories).
fn module_xml_files(dir: &Path) -> Vec<PathBuf> {
    files_with_extension(dir, "xml", may_hold_templates)
}

/// The template names declared in an XML file: every element with a `t-name` that is not an
/// extension (`t-inherit-mode="extension"`), dynamic names (`{{ }}`, `#{ }`) aside.
fn template_names(source: &str) -> Vec<String> {
    let Ok(doc) = roxmltree::Document::parse(source) else {
        return vec![];
    };
    doc.descendants()
        .filter(|node| node.is_element() && !crate::features::owl_xml_utils::is_template_extension(*node))
        .filter_map(|node| node.attribute("t-name"))
        .filter(|name| !name.is_empty() && !name.contains("{{") && !name.contains("#{"))
        .map(str::to_string)
        .collect()
}

/// Fingerprint of the files of a module. The format version is not part of it: a cache file
/// of another version is ignored as a whole.
fn module_signature(dir: &Path) -> u64 {
    let mut hasher = FxHasher::default();
    for f in module_py_files(dir).into_iter().chain(module_xml_files(dir)) {
        f.hash(&mut hasher);
        hash_stamp(&mut hasher, &f);
    }
    hasher.finish()
}

/// Hashes the size and the modification time of `file`, when it is there.
fn hash_stamp(hasher: &mut FxHasher, file: &Path) {
    if let Ok(meta) = fs::metadata(file) {
        meta.len().hash(hasher);
        if let Ok(m) = meta.modified()
            && let Ok(d) = m.duration_since(UNIX_EPOCH)
        {
            d.as_nanos().hash(hasher);
        }
    }
}

/// Module name -> its directory; the first addons path wins.
fn module_dirs_by_name(module_dirs: &[PathBuf]) -> HashMap<String, PathBuf> {
    let mut dirs = HashMap::new();
    for dir in module_dirs {
        if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
            dirs.entry(name.to_string()).or_insert_with(|| dir.clone());
        }
    }
    dirs
}

/// Fingerprint of `files` (paths, sizes, mtimes; a missing file counts too).
fn files_signature(files: &[String]) -> u64 {
    let mut hasher = FxHasher::default();
    for f in files {
        f.hash(&mut hasher);
        hash_stamp(&mut hasher, Path::new(f));
    }
    hasher.finish()
}

fn scan_modules_parallel(
    to_scan: &[(PathBuf, u64)],
    dirs: &HashMap<String, PathBuf>,
) -> Vec<(ModuleIndexEntry, ImportTargets)> {
    par_filter_map(to_scan, |(dir, signature)| scan_module(dir, *signature, dirs))
}

/// `filter_map` of `items` in up to 8 threads, the results in the order of the items.
fn par_filter_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> Option<R> + Sync) -> Vec<R> {
    let n = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 8);
    let chunk = items.len().div_ceil(n).max(1);
    let f = &f;
    std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .chunks(chunk)
            .map(|part| scope.spawn(move || part.iter().filter_map(f).collect::<Vec<_>>()))
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    })
}

fn scan_module(
    dir: &Path,
    signature: u64,
    dirs: &HashMap<String, PathBuf>,
) -> Option<(ModuleIndexEntry, ImportTargets)> {
    let name = dir.file_name()?.to_string_lossy().to_string();
    let manifest = fs::read_to_string(dir.join("__manifest__.py")).ok()?;
    let (depends, auto_install, countries) = parse_manifest(&manifest);
    let mut models = vec![];
    let mut parts = vec![];
    let mut imports = vec![];
    let own_files = module_py_files(dir);
    let mut constants = Constants {
        dirs,
        files: HashMap::new(),
        read: Default::default(),
        targets: Default::default(),
    };
    for file in own_files.iter() {
        if file.file_name().is_some_and(|n| n == "__manifest__.py") {
            continue;
        }
        let Ok(source) = fs::read_to_string(file) else { continue };
        imported_modules(&source, &mut imports);
        // Cheap pre-filter: most files have no model class.
        if !source.contains("_name") && !source.contains("_inherit") {
            continue;
        }
        let parsed = ruff_python_parser::parse_module(&source);
        let Ok(parsed) = parsed else { continue };
        let mut classes = vec![];
        collect_model_classes(parsed.suite(), &mut classes);
        let file_path = path_key(file);
        for mut class in classes {
            // `_name = NAME`, `_inherit = [NAME, 'b']`: module-level constants, also imported
            if let Some(name_ref) = class.name_ref.take() {
                class.name = constants.resolve(file, &name_ref, 0);
            }
            for item in std::mem::take(&mut class.inherit_refs) {
                match item {
                    InheritItem::Literal(name) => class.inherit.push(name),
                    InheritItem::Ref(reference) => class.inherit.extend(constants.resolve(file, &reference, 0)),
                }
            }
            if let Some(name) = &class.name {
                let line = source.as_bytes()[..class.offset.min(source.len())]
                    .iter()
                    .filter(|&&b| b == b'\n')
                    .count() as u32;
                models.push(IndexedModel {
                    name: name.clone(),
                    file: file_path.clone(),
                    line,
                });
            }
            if let Some(part) = class.into_part() {
                parts.push(part);
            }
        }
    }
    models.sort_by(|a, b| (&a.name, &a.file, a.line).cmp(&(&b.name, &b.file, b.line)));
    models.dedup();
    let targets = constants.targets;
    let extra_files: Vec<String> = constants
        .read
        .into_iter()
        .filter(|f| !own_files.contains(f))
        .map(|f| path_key(&f))
        .collect();
    let extra_signature = files_signature(&extra_files);
    let mut templates: Vec<String> = module_xml_files(dir)
        .iter()
        .filter_map(|f| fs::read_to_string(f).ok())
        .filter(|source| source.contains("t-name"))
        .flat_map(|source| template_names(&source))
        .collect();
    templates.sort();
    templates.dedup();
    imports.sort();
    imports.dedup();
    imports.retain(|module| *module != name);
    Some((ModuleIndexEntry {
        name,
        path: path_key(dir),
        depends,
        auto_install,
        countries,
        models,
        parts,
        signature,
        extra_files,
        extra_signature,
        templates,
        imports,
    }, targets))
}

/// The modules that `source` (Python) names through the addons namespace: `odoo.addons.<module>`
/// (an import, the target of a patch in a string) and `from odoo.addons import <module>, ...`.
/// Code reaches the Python objects of another module only this way.
fn imported_modules(source: &str, found: &mut Vec<String>) {
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    for (index, _) in source.match_indices("addons") {
        let rest = &source[index + "addons".len()..];
        if let Some(rest) = rest.strip_prefix('.') {
            let end = rest.find(|c| !is_name(c)).unwrap_or(rest.len());
            if end > 0 {
                found.push(rest[..end].to_string());
            }
        } else if let Some(rest) = rest.trim_start_matches([' ', '\t']).strip_prefix("import") {
            // up to the end of the statement: of the line, or of the parentheses
            let end = match rest.trim_start_matches([' ', '\t']).starts_with('(') {
                true => rest.find(')'),
                false => rest.find('\n'),
            };
            let names = &rest[..end.unwrap_or(rest.len())];
            found.extend(names.split(|c| !is_name(c)).filter(|n| !n.is_empty()).map(str::to_string));
        }
    }
}

/// `depends`, `auto_install` and whether `countries` is set.
fn parse_manifest(source: &str) -> (Vec<String>, AutoInstall, bool) {
    let mut depends = vec![];
    let mut auto_install = AutoInstall::No;
    let mut countries = false;
    let Ok(parsed) = ruff_python_parser::parse_module(source) else {
        return (depends, auto_install, countries);
    };
    let Some(Stmt::Expr(e)) = parsed.suite().first() else {
        return (depends, auto_install, countries);
    };
    let Expr::Dict(dict) = &*e.value else {
        return (depends, auto_install, countries);
    };
    for item in dict.items.iter() {
        let Some(Expr::StringLiteral(key)) = item.key.as_ref() else {
            continue;
        };
        match key.value.to_str() {
            "depends" => depends = string_list(&item.value),
            "auto_install" => auto_install = auto_install_of(&item.value),
            "countries" => countries = has_countries(&item.value),
            _ => {}
        }
    }
    (depends, auto_install, countries)
}

/// The rule of the `auto_install` of a manifest: `True`, or the modules (a list or a tuple)
/// that trigger it.
pub fn auto_install_of(value: &Expr) -> AutoInstall {
    match value {
        Expr::BooleanLiteral(b) if b.value => AutoInstall::AllDepends,
        Expr::List(_) | Expr::Tuple(_) => AutoInstall::Modules(string_list(value)),
        _ => AutoInstall::No,
    }
}

/// Whether the `countries` of a manifest restrict where the module is installed: an empty list
/// restricts nothing (Odoo `ir_module.py`: `not module.country_ids or ...`).
pub fn has_countries(value: &Expr) -> bool {
    !string_list(value).is_empty()
}

fn string_list(expr: &Expr) -> Vec<String> {
    let elts = match expr {
        Expr::List(l) => &l.elts,
        Expr::Tuple(t) => &t.elts,
        _ => return vec![],
    };
    elts.iter()
        .filter_map(|e| match e {
            Expr::StringLiteral(s) => Some(s.value.to_str().to_string()),
            _ => None,
        })
        .collect()
}

/// What the scan reads of a class body.
#[derive(Debug, Default, PartialEq)]
struct ModelClass {
    /// `_name`, if a string literal.
    name: Option<String>,
    /// `_name`, if a name or an attribute (`NAME`, `consts.NAME`): resolved by the scan.
    name_ref: Option<ConstRef>,
    /// When `_inherit` has names or attributes (`[NAME, 'b']`): all its elements, in order
    /// (`inherit` is then filled by the scan).
    inherit_refs: Vec<InheritItem>,
    /// `_inherit`, a string literal or a list/tuple of them.
    inherit: Vec<String>,
    /// The keys of `_inherits`.
    inherits: Vec<String>,
    /// Names defined directly in the body.
    members: Vec<String>,
    /// Offset of the class.
    offset: usize,
}

impl ModelClass {
    fn into_part(self) -> Option<ModelPart> {
        let model = self.name.clone().or_else(|| self.inherit.first().cloned())?;
        let mut parents: Vec<String> = self
            .inherit
            .into_iter()
            .chain(self.inherits)
            .filter(|m| *m != model)
            .collect();
        parents.dedup();
        Some(ModelPart {
            model,
            parents,
            members: self.members,
        })
    }
}

/// A reference to a module-level string constant: `NAME`, or `module.NAME` of an imported module.
#[derive(Debug, Clone, PartialEq)]
enum ConstRef {
    Name(String),
    Attribute(String, String),
}

impl ConstRef {
    fn of(expr: &Expr) -> Option<Self> {
        match expr {
            Expr::Name(n) => Some(ConstRef::Name(n.id.to_string())),
            Expr::Attribute(a) => match &*a.value {
                Expr::Name(n) => Some(ConstRef::Attribute(n.id.to_string(), a.attr.id.to_string())),
                _ => None,
            },
            _ => None,
        }
    }
}

/// An element of `_inherit`.
#[derive(Debug, Clone, PartialEq)]
enum InheritItem {
    Literal(String),
    Ref(ConstRef),
}

impl InheritItem {
    fn of(expr: &Expr) -> Option<Self> {
        match expr {
            Expr::StringLiteral(s) => Some(InheritItem::Literal(s.value.to_str().to_string())),
            other => ConstRef::of(other).map(InheritItem::Ref),
        }
    }
}

/// What a name imported at module level is.
#[derive(Debug, Clone)]
enum Imported {
    /// `from .consts import NAME [as A]`: `NAME` of that file.
    Name(PathBuf, String),
    /// `from . import consts`, `import odoo.addons.m.consts as A`: that file.
    Module(PathBuf),
}

/// The module-level string constants and imports of a Python file.
#[derive(Debug, Default)]
struct FileConstants {
    strings: HashMap<String, String>,
    imports: HashMap<String, Imported>,
}

/// Resolves the constants of `_name`/`_inherit` during a module scan, as the server does with
/// the loaded symbols: a constant of the same file, imported relatively or from
/// `odoo.addons.<module>` (other modules too), or an attribute of an imported module.
struct Constants<'a> {
    /// Module name -> directory, for `odoo.addons.<module>`.
    dirs: &'a HashMap<String, PathBuf>,
    files: HashMap<PathBuf, FileConstants>,
    /// Every file read for a constant.
    read: std::collections::BTreeSet<PathBuf>,
    /// Every `odoo.addons.<module>` followed, with the directory it resolved to.
    targets: ImportTargets,
}

impl Constants<'_> {
    fn resolve(&mut self, file: &Path, reference: &ConstRef, depth: u32) -> Option<String> {
        if depth > 4 {
            return None;
        }
        let constants = self.file(file);
        match reference {
            ConstRef::Name(name) => {
                if let Some(value) = constants.strings.get(name) {
                    return Some(value.clone());
                }
                match constants.imports.get(name).cloned()? {
                    Imported::Name(target, imported) => self.resolve(&target, &ConstRef::Name(imported), depth + 1),
                    Imported::Module(_) => None,
                }
            }
            ConstRef::Attribute(module, name) => match constants.imports.get(module).cloned()? {
                Imported::Module(target) => self.resolve(&target, &ConstRef::Name(name.clone()), depth + 1),
                // `from . import models` where `models` is a package: its `__init__.py`
                Imported::Name(..) => None,
            },
        }
    }

    fn file(&mut self, file: &Path) -> &FileConstants {
        if !self.files.contains_key(file) {
            self.read.insert(file.to_path_buf());
            let constants = fs::read_to_string(file)
                .ok()
                .and_then(|source| {
                    ruff_python_parser::parse_module(&source)
                        .ok()
                        .map(|p| file_constants(p.suite(), file, self.dirs, &mut self.targets))
                })
                .unwrap_or_default();
            self.files.insert(file.to_path_buf(), constants);
        }
        &self.files[file]
    }
}

/// The Python file of module `parts` (`["a", "b"]`) under `base`: `a/b.py` or `a/b/__init__.py`.
fn python_module_file(base: &Path, parts: &[&str]) -> Option<PathBuf> {
    let mut path = base.to_path_buf();
    for part in parts {
        path.push(part);
    }
    let file = path.with_extension("py");
    if file.is_file() {
        return Some(file);
    }
    let init = path.join("__init__.py");
    init.is_file().then_some(init)
}

/// The directory a module path (`odoo.addons.m.x`, or relative from `file` with `level` dots)
/// starts from, and the remaining parts.
fn import_base<'p>(
    file: &Path,
    level: u32,
    module: Option<&'p str>,
    dirs: &HashMap<String, PathBuf>,
    targets: &mut ImportTargets,
) -> Option<(PathBuf, Vec<&'p str>)> {
    let parts: Vec<&str> = module.map(|m| m.split('.').collect()).unwrap_or_default();
    if level > 0 {
        let mut base = file.parent()?.to_path_buf();
        for _ in 1..level {
            base = base.parent()?.to_path_buf();
        }
        return Some((base, parts));
    }
    match parts.as_slice() {
        ["odoo", "addons", module, rest @ ..] => {
            let dir = dirs.get(*module);
            targets.insert((*module).to_string(), dir.map(|d| path_key(d)));
            Some((dir?.clone(), rest.to_vec()))
        }
        _ => None,
    }
}

fn file_constants(
    stmts: &[Stmt],
    file: &Path,
    dirs: &HashMap<String, PathBuf>,
    targets: &mut ImportTargets,
) -> FileConstants {
    let mut out = FileConstants::default();
    let mut visit = |stmts: &[Stmt], out: &mut FileConstants| {
        for stmt in stmts {
            match stmt {
                Stmt::Assign(a) => {
                    if let Expr::StringLiteral(s) = &*a.value {
                        for target in a.targets.iter() {
                            if let Expr::Name(n) = target {
                                out.strings.insert(n.id.to_string(), s.value.to_str().to_string());
                            }
                        }
                    }
                }
                Stmt::AnnAssign(a) => {
                    if let (Expr::Name(n), Some(Expr::StringLiteral(s))) = (&*a.target, a.value.as_deref()) {
                        out.strings.insert(n.id.to_string(), s.value.to_str().to_string());
                    }
                }
                Stmt::ImportFrom(i) => {
                    let Some((base, parts)) = import_base(file, i.level, i.module.as_deref(), dirs, targets) else {
                        continue;
                    };
                    for alias in i.names.iter() {
                        let local = alias.asname.as_ref().unwrap_or(&alias.name).to_string();
                        let name = alias.name.to_string();
                        // `from pkg import sub`: a submodule, else a name of `pkg`
                        let mut sub = parts.clone();
                        sub.push(name.as_str());
                        if let Some(module) = python_module_file(&base, &sub) {
                            out.imports.insert(local, Imported::Module(module));
                        } else if let Some(module) = python_module_file(&base, &parts) {
                            out.imports.insert(local, Imported::Name(module, name));
                        }
                    }
                }
                Stmt::Import(i) => {
                    for alias in i.names.iter() {
                        let Some(asname) = alias.asname.as_ref() else { continue };
                        if let Some((base, parts)) = import_base(file, 0, Some(alias.name.as_str()), dirs, targets)
                            && let Some(module) = python_module_file(&base, &parts)
                        {
                            out.imports.insert(asname.to_string(), Imported::Module(module));
                        }
                    }
                }
                _ => {}
            }
        }
    };
    visit(stmts, &mut out);
    // `try: from ... except ImportError: ...`, `if TYPE_CHECKING: ...`
    for stmt in stmts {
        match stmt {
            Stmt::Try(t) => visit(&t.body, &mut out),
            Stmt::If(i) => visit(&i.body, &mut out),
            _ => {}
        }
    }
    out
}

fn is_name(expr: &Expr, id: &str) -> bool {
    matches!(expr, Expr::Name(n) if n.id.as_str() == id)
}

/// Classes with a `_name` or `_inherit` (`_name = "model"`, `_name: str = "model"`,
/// `_name = _description = "model"`) directly in their body, at any depth.
fn collect_model_classes(stmts: &[Stmt], out: &mut Vec<ModelClass>) {
    for stmt in stmts {
        match stmt {
            Stmt::ClassDef(class) => {
                let mut found = ModelClass {
                    offset: class.range.start().to_usize(),
                    ..Default::default()
                };
                let mut is_model = false;
                for s in class.body.iter() {
                    let (targets, value): (Vec<&Expr>, Option<&Expr>) = match s {
                        Stmt::Assign(a) => (a.targets.iter().collect(), Some(&*a.value)),
                        Stmt::AnnAssign(a) => (vec![&*a.target], a.value.as_deref()),
                        Stmt::FunctionDef(f) => {
                            found.members.push(f.name.id.to_string());
                            continue;
                        }
                        _ => continue,
                    };
                    for target in &targets {
                        if let Expr::Name(n) = target {
                            found.members.push(n.id.to_string());
                        }
                    }
                    if targets.iter().any(|t| is_name(t, "_name")) {
                        is_model = true;
                        match value {
                            Some(Expr::StringLiteral(s)) => found.name = Some(s.value.to_str().to_string()),
                            Some(v) => found.name_ref = ConstRef::of(v),
                            None => {}
                        }
                    }
                    if targets.iter().any(|t| is_name(t, "_inherit")) {
                        is_model = true;
                        found.inherit = match value {
                            Some(Expr::StringLiteral(s)) => vec![s.value.to_str().to_string()],
                            Some(v) => string_list(v),
                            None => vec![],
                        };
                        let items: Vec<InheritItem> = match value {
                            Some(Expr::List(l)) => l.elts.iter().filter_map(InheritItem::of).collect(),
                            Some(Expr::Tuple(t)) => t.elts.iter().filter_map(InheritItem::of).collect(),
                            Some(v) => InheritItem::of(v).into_iter().collect(),
                            None => vec![],
                        };
                        if items.iter().any(|i| matches!(i, InheritItem::Ref(_))) {
                            found.inherit.clear();
                            found.inherit_refs = items;
                        }
                    }
                    // `_inherits = {'res.partner': 'partner_id'}`: the fields of the parent are fields of the model.
                    if targets.iter().any(|t| is_name(t, "_inherits"))
                        && let Some(Expr::Dict(dict)) = value
                    {
                        found.inherits = dict
                            .items
                            .iter()
                            .filter_map(|item| match item.key.as_ref() {
                                Some(Expr::StringLiteral(key)) => Some(key.value.to_str().to_string()),
                                _ => None,
                            })
                            .collect();
                    }
                }
                if is_model
                    && (found.name.is_some()
                        || found.name_ref.is_some()
                        || !found.inherit.is_empty()
                        || !found.inherit_refs.is_empty())
                {
                    found.members.sort();
                    found.members.dedup();
                    out.push(found);
                }
                collect_model_classes(&class.body, out);
            }
            Stmt::If(i) => {
                collect_model_classes(&i.body, out);
                for clause in i.elif_else_clauses.iter() {
                    collect_model_classes(&clause.body, out);
                }
            }
            Stmt::Try(t) => collect_model_classes(&t.body, out),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;

    #[test]
    fn manifest_is_parsed() {
        let (deps, auto, countries) =
            parse_manifest("{'name': 'x', 'depends': ['base', 'mail'], 'auto_install': True}");
        assert_eq!(deps, vec!["base", "mail"]);
        assert_eq!(auto, AutoInstall::AllDepends);
        assert!(!countries);
        let (_, auto, _) = parse_manifest("{'depends': ['a', 'b'], 'auto_install': ['a']}");
        assert_eq!(auto, AutoInstall::Modules(vec!["a".to_string()]));
        let (_, auto, countries) =
            parse_manifest("{'depends': ['account'], 'auto_install': ['account'], 'countries': ['be']}");
        assert_eq!(
            auto,
            AutoInstall::Modules(vec!["account".to_string()]),
            "the rule is kept, the closure decides"
        );
        assert!(countries);
    }

    fn mk(name: &str, deps: &[&str], auto: AutoInstall) -> ModuleIndexEntry {
        ModuleIndexEntry {
            name: name.to_string(),
            path: name.to_string(),
            depends: deps.iter().map(|s| s.to_string()).collect(),
            auto_install: auto,
            countries: false,
            models: vec![],
            parts: vec![],
            signature: 0,
            extra_files: vec![],
            extra_signature: 0,
            templates: vec![],
            imports: vec![],
        }
    }

    #[test]
    fn whole_words_only() {
        assert!(spells_word("partner.vat = 1", "vat"));
        assert!(spells_word("<field name=\"vat\"/>", "vat"));
        assert!(spells_word("vat", "vat"));
        assert!(!spells_word("private = activate", "vat"));
        assert!(!spells_word("vat_label, _vat, vat2", "vat"));
        assert!(spells_word("private, self.vat", "vat"));
        assert!(spells_word("env['sale.order.line']", "sale.order"));
        assert!(spells_word("t-call=\"web.layout\"", "web.layout"));
        assert!(!spells_word("anything", ""));
    }

    #[test]
    fn imported_modules_of_a_source() {
        let source = concat!(
            "from odoo.addons.sale.models import sale_order\n",
            "import odoo.addons.web as web\n",
            "from odoo.addons import mail, account as acc\n",
            "from odoo.addons import (\n    stock,\n    purchase,\n)\n",
            "from odoo import addons\n",
            "@patch('odoo.addons.crm.models.crm_lead.Lead.write')\n",
            "addons_path = 1\n",
        );
        let mut found = vec![];
        imported_modules(source, &mut found);
        found.sort();
        assert_eq!(found, ["acc", "account", "as", "crm", "mail", "purchase", "sale", "stock", "web"]);
    }

    #[test]
    fn reaching_follows_depends_and_imports() {
        let mut importer = mk("importer", &["base"], AutoInstall::No);
        importer.imports = vec!["target".to_string()];
        let mut index = ModuleIndex::default();
        for e in [
            mk("base", &[], AutoInstall::No),
            mk("target", &["base"], AutoInstall::No),
            mk("direct", &["target"], AutoInstall::No),
            mk("indirect", &["direct"], AutoInstall::No),
            importer,
            mk("through_importer", &["importer"], AutoInstall::No),
            mk("other", &["base"], AutoInstall::No),
        ] {
            index.by_name.insert(e.name.clone(), e);
        }
        let mut reaching: Vec<String> = index.modules_reaching(&HashSet::from(["target".to_string()])).into_iter().collect();
        reaching.sort();
        assert_eq!(reaching, ["direct", "importer", "indirect", "target", "through_importer"]);
        assert_eq!(index.modules_reaching(&HashSet::from(["base".to_string()])).len(), 7);
    }

    #[test]
    fn closure_follows_depends_and_auto_install() {
        let mut index = ModuleIndex::default();
        for e in [
            mk("base", &[], AutoInstall::No),
            mk("sale", &["base"], AutoInstall::No),
            mk("stock", &["base"], AutoInstall::No),
            mk("sale_stock", &["sale", "stock"], AutoInstall::AllDepends),
            mk("sale_extra", &["sale"], AutoInstall::AllDepends),
            mk("crm", &["base"], AutoInstall::No),
        ] {
            index.insert_entry(e);
        }
        let c = index.install_closure(["sale"], true);
        assert!(c.contains("sale") && c.contains("base") && c.contains("sale_extra"));
        assert!(!c.contains("stock") && !c.contains("sale_stock") && !c.contains("crm"));
        let c = index.install_closure(["sale", "stock"], true);
        assert!(c.contains("sale_stock"));
    }

    /// Odoo 18.0+ installs a localization only for a company of its countries; 17.0 does not
    /// look at `countries` (`ir_module.py`, `button_install`).
    #[test]
    fn closure_countries_by_version() {
        let mut index = ModuleIndex::default();
        index.insert_entry(mk("base", &[], AutoInstall::No));
        index.insert_entry(mk("account", &["base"], AutoInstall::No));
        let mut l10n = mk("l10n_be_extra", &["account"], AutoInstall::AllDepends);
        l10n.countries = true;
        index.insert_entry(l10n);
        assert!(
            index.install_closure(["account"], false).contains("l10n_be_extra"),
            "17.0: followed"
        );
        assert!(
            !index.install_closure(["account"], true).contains("l10n_be_extra"),
            "18.0: not followed"
        );
    }

    fn classes(source: &str) -> Vec<ModelClass> {
        let parsed = ruff_python_parser::parse_module(source).unwrap();
        let mut out = vec![];
        collect_model_classes(parsed.suite(), &mut out);
        out
    }

    #[test]
    fn chained_name_and_members_are_indexed() {
        let found = classes(concat!(
            "class A(models.Model):\n    _name = 'a.b'\n    _inherit = 'c'\n",
            "class B:\n    _name: str = 'd'\n",
            "class C(models.Model):\n    _name = _description = 'chain'\n",
            "class D(models.Model):\n    _inherit = ['sale.order', 'mail.thread']\n",
            "    x = fields.Char()\n    y: int = 1\n    def f(self):\n        pass\n",
            "class E:\n    x = 1\n",
        ));
        let names: Vec<_> = found.iter().map(|c| c.name.as_deref()).collect();
        assert_eq!(names, vec![Some("a.b"), Some("d"), Some("chain"), None]);
        assert_eq!(found[0].offset, 0);
        let parts: Vec<ModelPart> = found.into_iter().filter_map(ModelClass::into_part).collect();
        assert_eq!(
            parts[0],
            ModelPart {
                model: "a.b".into(),
                parents: vec!["c".into()],
                members: vec!["_inherit".into(), "_name".into()]
            }
        );
        assert_eq!(parts[2].model, "chain");
        assert_eq!(
            parts[3],
            ModelPart {
                model: "sale.order".into(),
                parents: vec!["mail.thread".into()],
                members: vec!["_inherit".into(), "f".into(), "x".into(), "y".into()],
            }
        );
    }

    // --- persistence ---

    struct Fx {
        _temp: TempDir,
        addons: PathBuf,
        cache: PathBuf,
    }

    fn fx() -> Fx {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (addons, cache) = (root.join("addons"), root.join("cache"));
        for (name, model) in [("mod_a", "a.a"), ("mod_b", "b.b")] {
            write_module(&addons, name, model);
        }
        Fx {
            _temp: temp,
            addons,
            cache,
        }
    }

    fn write_module(addons: &Path, name: &str, model: &str) {
        let dir = addons.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("__manifest__.py"), "{'depends': ['base']}\n").unwrap();
        fs::write(dir.join("__init__.py"), "from . import models\n").unwrap();
        fs::write(
            dir.join("models.py"),
            format!("class M(models.Model):\n    _name = '{model}'\n"),
        )
        .unwrap();
    }

    fn load(fx: &Fx) -> ModuleIndex {
        ModuleIndex::load_or_build(std::slice::from_ref(&fx.addons), Some(&fx.cache))
    }

    fn cache_files(fx: &Fx) -> Vec<String> {
        let mut files: Vec<String> = fs::read_dir(&fx.cache)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        files.sort();
        files
    }

    fn file_version(path: &Path) -> u32 {
        serde_json::from_slice::<IndexFileVersion>(&fs::read(path).unwrap())
            .unwrap()
            .version
    }

    #[test]
    fn index_is_written_and_read_back() {
        let fx = fx();
        let first = load(&fx);
        assert_eq!(
            (
                first.load_report().scanned,
                first.load_report().cache,
                first.load_report().written
            ),
            (2, CacheState::Missing, true)
        );
        let file = first.cache_file().unwrap().to_path_buf();
        assert!(file.is_file());
        assert_eq!(file_version(&file), INDEX_FORMAT_VERSION);
        let second = load(&fx);
        assert_eq!(
            (
                second.load_report().scanned,
                second.load_report().cache,
                second.load_report().written
            ),
            (0, CacheState::Valid, false)
        );
        assert_eq!(second.modules_declaring_model("a.a"), ["mod_a"]);
        assert_eq!(second.modules_declaring_model("b.b"), ["mod_b"]);
    }

    #[test]
    fn changed_module_is_rescanned() {
        let fx = fx();
        load(&fx);
        let models = fx.addons.join("mod_a").join("models.py");
        let mut source = fs::read_to_string(&models).unwrap();
        source.push_str("class N(models.Model):\n    _name = 'a.new'\n");
        fs::write(&models, &source).unwrap();
        let index = load(&fx);
        assert_eq!(index.load_report().scanned, 1, "only mod_a changed");
        assert_eq!(index.modules_declaring_model("a.new"), ["mod_a"]);
        // same size, new modification time
        let file = fs::File::options().write(true).open(&models).unwrap();
        file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(10))
            .unwrap();
        drop(file);
        let index = load(&fx);
        assert_eq!(index.load_report().scanned, 1);
        assert_eq!(load(&fx).load_report().scanned, 0);
    }

    #[test]
    fn other_format_version_is_ignored() {
        let fx = fx();
        let file = load(&fx).cache_file().unwrap().to_path_buf();
        let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        json["version"] = 999.into();
        fs::write(&file, serde_json::to_vec(&json).unwrap()).unwrap();
        let index = load(&fx);
        assert_eq!(
            (
                index.load_report().cache,
                index.load_report().scanned,
                index.load_report().written
            ),
            (CacheState::OtherVersion, 2, true)
        );
        assert_eq!(file_version(&file), INDEX_FORMAT_VERSION);
        // an older format whose entries do not even deserialize
        fs::write(&file, br#"{"version": 3, "modules": {"x": {"name": 1}}}"#).unwrap();
        assert_eq!(load(&fx).load_report().cache, CacheState::OtherVersion);
    }

    #[test]
    fn corrupt_file_is_ignored() {
        let fx = fx();
        let file = load(&fx).cache_file().unwrap().to_path_buf();
        let valid = fs::read(&file).unwrap();
        for garbage in [b"not json at all".to_vec(), valid[..valid.len() / 2].to_vec()] {
            fs::write(&file, garbage).unwrap();
            let index = load(&fx);
            assert_eq!(
                (index.load_report().cache, index.load_report().scanned),
                (CacheState::Corrupt, 2)
            );
            assert_eq!(index.modules_declaring_model("a.a"), ["mod_a"]);
            assert_eq!(
                load(&fx).load_report().cache,
                CacheState::Valid,
                "a valid file is written back"
            );
        }
    }

    #[test]
    fn removed_module_is_dropped() {
        let fx = fx();
        let file = load(&fx).cache_file().unwrap().to_path_buf();
        fs::remove_dir_all(fx.addons.join("mod_b")).unwrap();
        let index = load(&fx);
        assert!(index.get("mod_b").is_none() && index.modules_declaring_model("b.b").is_empty());
        let content = fs::read_to_string(&file).unwrap();
        assert!(!content.contains("mod_b"), "mod_b should be gone from the file");
        assert!(content.contains("mod_a"));
    }

    #[test]
    fn no_tmp_file_left() {
        let fx = fx();
        let file = load(&fx).cache_file().unwrap().to_path_buf();
        assert_eq!(
            cache_files(&fx),
            vec![file.file_name().unwrap().to_string_lossy().to_string()]
        );
        // a failed rename (the target is a directory) leaves no tmp file either
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let index = load(&fx);
        assert!(!index.load_report().written);
        assert_eq!(
            cache_files(&fx),
            vec![file.file_name().unwrap().to_string_lossy().to_string()]
        );
    }

    #[test]
    fn old_cache_files_are_pruned() {
        let fx = fx();
        load(&fx);
        let current = fx.cache.join(&cache_files(&fx)[0]);
        let set_age = |path: &Path, secs: u64| {
            let file = fs::File::options().append(true).open(path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(secs))
                .unwrap();
        };
        let old = fx.cache.join("00000000000000aa.json");
        let recent = fx.cache.join("00000000000000bb.json");
        let old_tmp = fx.cache.join("00000000000000cc.tmp123");
        let fresh_tmp = fx.cache.join("00000000000000dd.tmp456");
        let other = fx.cache.join("notes.txt");
        for path in [&old, &recent, &old_tmp, &fresh_tmp, &other] {
            fs::write(path, "x").unwrap();
        }
        set_age(&old, 90 * 24 * 3600);
        set_age(&old_tmp, 2 * 3600);
        set_age(&other, 90 * 24 * 3600);
        set_age(&current, 90 * 24 * 3600);
        let index = load(&fx);
        assert_eq!(index.load_report().pruned, 2);
        assert!(!old.exists() && !old_tmp.exists());
        assert!(current.exists() && recent.exists() && fresh_tmp.exists() && other.exists());
        let age = SystemTime::now()
            .duration_since(fs::metadata(&current).unwrap().modified().unwrap())
            .unwrap();
        assert!(age < Duration::from_secs(3600), "the current file is touched when used");
        // beyond CACHE_MAX_FILES: the least recently used go, the current file stays
        for i in 0..CACHE_MAX_FILES + 3 {
            let path = fx.cache.join(format!("{:016x}.json", 0x1000 + i));
            fs::write(&path, "x").unwrap();
            set_age(&path, 60 * (i as u64 + 1));
        }
        load(&fx);
        let index_files: Vec<String> = cache_files(&fx).into_iter().filter(|n| n.ends_with(".json")).collect();
        assert_eq!(index_files.len(), CACHE_MAX_FILES);
        assert!(current.exists());
        assert!(
            !fx.cache
                .join(format!("{:016x}.json", 0x1000 + CACHE_MAX_FILES + 2))
                .exists(),
            "the oldest is removed"
        );
    }

    /// D3: a module whose constant comes from a module that appears later is scanned again.
    #[test]
    fn constant_of_a_module_that_appears_later_is_resolved() {
        let temp = TempDir::new().unwrap();
        let addons = fs::canonicalize(temp.path()).unwrap();
        let cache = addons.join(".cache");
        let write = |path: &str, content: &str| {
            let path = addons.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        };
        write("late_b/__manifest__.py", "{'depends': ['base']}\n");
        write(
            "late_b/models.py",
            "from odoo import models\nfrom odoo.addons.late_a.consts import NAME\n\
             class X(models.Model):\n    _name = NAME\n",
        );
        let load = || ModuleIndex::load_or_build(std::slice::from_ref(&addons), Some(&cache));
        let first = load();
        assert!(first.modules_declaring_model("late.model").is_empty(), "late_a is not there yet");
        // the module the constant comes from appears: the cache is not enough
        write("late_a/__manifest__.py", "{'depends': ['base']}\n");
        write("late_a/consts.py", "NAME = 'late.model'\n");
        let second = load();
        assert_eq!(
            second.modules_declaring_model("late.model"),
            ["late_b"],
            "the module that imports the constant is scanned again"
        );
    }

    /// P1: a module that appears while the server runs (`refresh_module`, the runtime path) resolves the
    /// constants other modules import from it, without a new `load_or_build`.
    #[test]
    fn constant_of_a_module_that_appears_at_runtime_is_resolved() {
        let temp = TempDir::new().unwrap();
        let addons = fs::canonicalize(temp.path()).unwrap();
        let write = |path: &str, content: &str| {
            let path = addons.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        };
        write("late_b/__manifest__.py", "{'depends': ['base']}\n");
        write(
            "late_b/models.py",
            "from odoo import models\nfrom odoo.addons.late_a.consts import NAME\n\
             class X(models.Model):\n    _name = NAME\n",
        );
        let mut index = ModuleIndex::load_or_build(std::slice::from_ref(&addons), None);
        assert!(index.modules_declaring_model("late.model").is_empty(), "late_a is not there yet");
        write("late_a/__manifest__.py", "{'depends': ['base']}\n");
        write("late_a/consts.py", "NAME = 'late.model'\n");
        assert!(index.refresh_module(&addons.join("late_a")).is_some());
        assert_eq!(
            index.modules_declaring_model("late.model"),
            ["late_b"],
            "the module that imports the constant is scanned again by refresh_module"
        );
    }

    #[test]
    fn constant_names_are_resolved() {
        let temp = TempDir::new().unwrap();
        let addons = fs::canonicalize(temp.path()).unwrap();
        let write = |path: &str, content: &str| {
            let path = addons.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        };
        write("cst/__manifest__.py", "{'depends': ['base']}\n");
        write(
            "cst/models/consts.py",
            "IMPORTED = 'cst.imported'\nATTR = 'cst.attr'\nCROSS: str = 'cst.cross'\n",
        );
        write(
            "cst/models/models.py",
            concat!(
                "from odoo import models\nfrom .consts import IMPORTED as IMP\nfrom . import consts\n",
                "LOCAL = 'cst.local'\n",
                "class A(models.Model):\n    _name = LOCAL\n",
                "class B(models.Model):\n    _name = IMP\n",
                "class C(models.Model):\n    _name = consts.ATTR\n",
                "class D(models.Model):\n    _inherit = [LOCAL, 'cst.other']\n    d = 1\n",
                "class E(models.Model):\n    _name = UNKNOWN\n",
            ),
        );
        write("cst2/__manifest__.py", "{'depends': ['cst']}\n");
        write(
            "cst2/models.py",
            "from odoo import models\nfrom odoo.addons.cst.models.consts import CROSS\n\
             class X(models.Model):\n    _name = CROSS\n",
        );
        let cache = addons.join(".cache");
        let index = ModuleIndex::load_or_build(std::slice::from_ref(&addons), Some(&cache));
        let declared = |m: &str| index.modules_declaring_model(m).to_vec();
        assert_eq!(declared("cst.local"), ["cst"]);
        assert_eq!(declared("cst.imported"), ["cst"]);
        assert_eq!(declared("cst.attr"), ["cst"]);
        assert_eq!(declared("cst.cross"), ["cst2"], "a constant of another module");
        assert_eq!(
            index.modules_adding_member("cst.local", "d"),
            ["cst"],
            "_inherit = [LOCAL, ...]"
        );
        assert_eq!(index.models_of_module("cst"), ["cst.attr", "cst.imported", "cst.local"]);
        // a change in the file of another module the constant comes from rescans the module
        write(
            "cst/models/consts.py",
            "IMPORTED = 'cst.imported'\nATTR = 'cst.attr'\nCROSS: str = 'cst.cross2'\n",
        );
        let index = ModuleIndex::load_or_build(std::slice::from_ref(&addons), Some(&cache));
        assert_eq!(
            index.load_report().scanned,
            2,
            "cst (its own file) and cst2 (its constant)"
        );
        assert_eq!(index.modules_declaring_model("cst.cross2"), ["cst2"]);
    }

    #[test]
    fn templates_are_indexed() {
        let fx = fx();
        let dir = fx.addons.join("mod_a");
        let write = |path: &str, content: &str| {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        };
        write(
            "views/templates.xml",
            "<odoo><template id=\"t\" t-name=\"mod_a.Data\"><div/></template></odoo>\n",
        );
        write(
            "static/src/owl.xml",
            concat!(
                "<templates><t t-name=\"Plain\"><div/></t><t t-name=\"other.Prefixed\"/>",
                "<t t-name=\"web.X\" t-inherit=\"web.X\" t-inherit-mode=\"extension\"/>",
                "<t t-name=\"{{ dyn }}\"/></templates>\n",
            ),
        );
        write(
            "static/lib/vendor.xml",
            "<templates><t t-name=\"Vendor\"/></templates>\n",
        );
        let index = load(&fx);
        assert_eq!(
            index.templates_of_module("mod_a"),
            ["Plain", "mod_a.Data", "other.Prefixed"]
        );
        assert_eq!(index.modules_declaring_template("other.Prefixed"), ["mod_a"]);
        assert!(
            index.modules_declaring_template("Vendor").is_empty()
                && index.modules_declaring_template("web.X").is_empty()
        );
        // a changed template file rescans the module
        write("static/src/owl.xml", "<templates><t t-name=\"Plain2\"/></templates>\n");
        let index = load(&fx);
        assert_eq!(index.load_report().scanned, 1);
        assert_eq!(index.modules_declaring_template("Plain2"), ["mod_a"]);
        assert!(index.modules_declaring_template("Plain").is_empty());
    }

    #[test]
    fn member_providers_follow_parents() {
        let temp = TempDir::new().unwrap();
        let addons = fs::canonicalize(temp.path()).unwrap();
        let write = |name: &str, models: &str| {
            let dir = addons.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("__manifest__.py"), "{'depends': ['base']}\n").unwrap();
            fs::write(dir.join("models.py"), models).unwrap();
        };
        write(
            "m_order",
            "class O(models.Model):\n    _name = 'x.order'\n    name = fields.Char()\n",
        );
        write(
            "m_ext",
            "class O(models.Model):\n    _inherit = 'x.order'\n    ext = fields.Char()\n",
        );
        write(
            "m_mixin",
            "class Mx(models.AbstractModel):\n    _name = 'x.mixin'\n    mixed = fields.Char()\n",
        );
        write(
            "m_link",
            "class O(models.Model):\n    _inherit = ['x.order', 'x.mixin']\n",
        );
        write(
            "m_partner",
            "class P(models.Model):\n    _name = 'x.partner'\n    delegated = fields.Char()\n",
        );
        write(
            "m_inherits",
            "class O(models.Model):\n    _inherit = 'x.order'\n    _inherits = {'x.partner': 'partner_id'}\n",
        );
        write(
            "m_base",
            "class B(models.AbstractModel):\n    _inherit = 'base'\n    everywhere = fields.Char()\n",
        );
        let mut index = ModuleIndex::load_or_build(std::slice::from_ref(&addons), None);
        assert_eq!(index.load_report().cache, CacheState::Disabled);
        assert_eq!(index.modules_adding_member("x.order", "ext"), ["m_ext"]);
        assert_eq!(
            index.modules_adding_member("x.order", "mixed"),
            ["m_link", "m_mixin"],
            "the module linking the mixin too"
        );
        assert_eq!(
            index.modules_adding_member("x.order", "delegated"),
            ["m_inherits", "m_partner"],
            "through _inherits"
        );
        assert_eq!(
            index.modules_adding_member("x.order", "everywhere"),
            ["m_base"],
            "a member added to base"
        );
        assert!(index.modules_adding_member("x.order", "nope").is_empty());
        assert_eq!(index.models_of_module("m_link"), ["x.order"]);
        // the other way: the classes that define a member of a model again for it or its heirs
        assert_eq!(index.modules_overriding_member("x.order", "ext"), ["m_ext"], "no other class defines it");
        assert_eq!(index.modules_overriding_member("x.mixin", "ext"), ["m_ext", "m_link"], "an heir, and the class that makes it one");
        assert_eq!(index.modules_overriding_member("x.order", "mixed"), ["m_link", "m_mixin"], "of a parent, which m_link may put first");
        assert!(index.modules_overriding_member("x.order", "everywhere").is_empty(), "base comes after every model");
        assert_eq!(index.modules_overriding_member("base", "ext"), ["m_ext"], "every model inherits base");
        assert!(index.modules_overriding_member("x.mixin", "nope").is_empty());
        // models that inherit each other
        write("m_cycle", "class A(models.Model):\n    _name = 'x.a'\n    _inherit = ['x.b']\n    def turn(self): pass\n\nclass B(models.Model):\n    _name = 'x.b'\n    _inherit = ['x.a']\n");
        write("m_grandkid", "from odoo.addons.m_cycle import models\n\nclass C(models.Model):\n    _name = 'x.c'\n    _inherit = 'x.b'\n    def turn(self): pass\n");
        write("m_imports", "from odoo.addons.m_grandkid.models import C\n");
        for module in ["m_cycle", "m_grandkid", "m_imports"] {
            index.refresh_module(&addons.join(module));
        }
        assert_eq!(index.modules_overriding_member("x.a", "turn"), ["m_cycle", "m_grandkid"]);
        assert!(index.modules_overriding_member("x.a", "mixed").is_empty(), "of a model that is no parent of its heirs");
        assert_eq!(index.modules_importing("m_cycle"), ["m_grandkid", "m_imports"]);
        assert!(index.modules_importing("m_imports").is_empty());
        // a module created while the server runs
        write(
            "m_late",
            "class O(models.Model):\n    _inherit = 'x.order'\n    late = fields.Char()\n",
        );
        assert!(index.modules_adding_member("x.order", "late").is_empty());
        assert_eq!(
            index.refresh_module(&addons.join("m_late")).map(|e| e.name.as_str()),
            Some("m_late")
        );
        assert_eq!(index.modules_adding_member("x.order", "late"), ["m_late"]);
        // not scanned again while its files keep their sizes and times
        let file = addons.join("m_late/models.py");
        let modified = fs::metadata(&file).unwrap().modified().unwrap();
        let content = fs::read_to_string(&file).unwrap();
        fs::write(&file, content.replace("late = ", "soon = ")).unwrap();
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert!(index.refresh_module(&addons.join("m_late")).is_some());
        assert_eq!(index.modules_adding_member("x.order", "late"), ["m_late"]);
        fs::write(&file, content.replace("late = ", "later = ")).unwrap();
        assert!(index.refresh_module(&addons.join("m_late")).is_some());
        assert!(index.modules_adding_member("x.order", "late").is_empty());
        assert_eq!(index.modules_adding_member("x.order", "later"), ["m_late"]);
        fs::remove_dir_all(addons.join("m_late")).unwrap();
        assert!(index.refresh_module(&addons.join("m_late")).is_none());
        assert!(index.get("m_late").is_none() && index.modules_adding_member("x.order", "later").is_empty());
    }
}
