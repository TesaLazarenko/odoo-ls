//! Which oxc lint rules run on a JS file, and with which options.
//!
//! The configuration of a file comes from the first of:
//! 1. `js_lint_config` in `odools.toml`: one config file for every JS file (`*oxlintrc*.json`
//!    natively, any other name as an ESLint config);
//! 2. the project's config nearest to the file, walking up its directories: `.oxlintrc.json`
//!    natively (oxlint: the nearest one wins, rules on top of oxc's default set), else
//!    `.eslintrc.json` / `.eslintrc` (JSON) translated, cascading up to `"root": true` like ESLint 8;
//! 3. Odoo's profile, `<odoo_path>/addons/web/tooling/_eslintrc.json` translated, limited to the
//!    rules oxc runs by default (the server ran nothing else before: the other rules of the profile,
//!    `curly`, `prefer-const`, `no-empty`..., are left for later) and kept at warning severity; it
//!    ignores the generated `o_spreadsheet.js`, as Odoo's `_eslintignore` does;
//! 4. oxc's default set (correctness rules), when there is no Odoo profile either.
//!
//! The files of a `lib/` directory under `static/` (`static/lib/`, `static/src/**/lib/`) are never linted, whatever
//! config applies: third-party code by the convention of Odoo and OCA (`test_eslint.py` excludes them too).
//!
//! An ESLint config is translated in part: `rules` (with their options), `extends`
//! (`eslint:recommended` of ESLint 8, `prettier` / `plugin:prettier/recommended`, relative paths to
//! other JSON configs), `env`, `globals`, `plugins` that oxc has built in, `overrides` (`files` and
//! `excludedFiles` as minimatch reads them, and all the keys of a config), `noInlineConfig` and `ignorePatterns`
//! (with the files and directories that start with a dot, and `node_modules`). Everything else is ignored:
//! shared configs in `extends` (`plugin:x/y`, `eslint-config-x`, `eslint:all`), `parser`,
//! `parserOptions`, `settings`, `.eslintignore`, `package.json#eslintConfig`. A rule oxc does not
//! have (`no-dupe-args`, `no-restricted-syntax`, `prettier/prettier`...), or whose options it
//! rejects, is skipped with a log line; so is `no-undef`, which oxc runs without the
//! `/* global x */` comments ESLint reads (false reports). Configs that are code or YAML
//! (`.eslintrc.js`, `.eslintrc.cjs`, `.eslintrc.yaml`, `.eslintrc.yml`, `eslint.config.*`) are not
//! read: the file falls back to Odoo's profile.
//!
//! A linter is built once per config (cached by the config files it comes from) and, for an ESLint config, per set
//! of `overrides` that hold for a file; the config of a directory is looked up once. [`JsLint::clear`] forgets all when a
//! config file changes.

use crate::core::js_import_graph::normalize;
use crate::core::minimatch::{IgnorePatterns, Minimatch};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use oxc_linter::{
    ConfigStore, ConfigStoreBuilder, ExternalPluginStore, LintIgnoreMatcher, LintOptions, LintPlugins, Linter, Oxlintrc,
};
use serde_json::{Map, Value, json};
use tracing::{info, warn};

use crate::utils::{HashMap, HashSet};

/// The rules of `eslint:recommended` in ESLint 8 (`@eslint/js` 8.57), the version Odoo pins.
/// `no-extra-semi` and `no-mixed-spaces-and-tabs` are formatting rules (`prettier` turns them off) and oxc has neither.
const ESLINT8_RECOMMENDED: &[&str] = &[
    "constructor-super",
    "for-direction",
    "getter-return",
    "no-async-promise-executor",
    "no-case-declarations",
    "no-class-assign",
    "no-compare-neg-zero",
    "no-cond-assign",
    "no-const-assign",
    "no-constant-condition",
    "no-control-regex",
    "no-debugger",
    "no-delete-var",
    "no-dupe-args",
    "no-dupe-class-members",
    "no-dupe-else-if",
    "no-dupe-keys",
    "no-duplicate-case",
    "no-empty",
    "no-empty-character-class",
    "no-empty-pattern",
    "no-ex-assign",
    "no-extra-boolean-cast",
    "no-extra-semi",
    "no-fallthrough",
    "no-func-assign",
    "no-global-assign",
    "no-import-assign",
    "no-inner-declarations",
    "no-invalid-regexp",
    "no-irregular-whitespace",
    "no-loss-of-precision",
    "no-misleading-character-class",
    "no-mixed-spaces-and-tabs",
    "no-new-symbol",
    "no-nonoctal-decimal-escape",
    "no-obj-calls",
    "no-octal",
    "no-prototype-builtins",
    "no-redeclare",
    "no-regex-spaces",
    "no-self-assign",
    "no-setter-return",
    "no-shadow-restricted-names",
    "no-sparse-arrays",
    "no-this-before-super",
    "no-undef",
    "no-unexpected-multiline",
    "no-unreachable",
    "no-unsafe-finally",
    "no-unsafe-negation",
    "no-unsafe-optional-chaining",
    "no-unused-labels",
    "no-unused-vars",
    "no-useless-backreference",
    "no-useless-catch",
    "no-useless-escape",
    "no-with",
    "require-yield",
    "use-isnan",
    "valid-typeof",
];

/// The rules `eslint-config-prettier` (`extends: prettier`) turns off that oxc may run: formatting is Prettier's job.
const PRETTIER_OFF: &[&str] = &[
    "curly",
    "no-unexpected-multiline",
    "no-extra-semi",
    "no-mixed-spaces-and-tabs",
    "unicorn/empty-brace-spaces",
    "unicorn/no-nested-ternary",
    "unicorn/number-literal-case",
    "unicode-bom",
];

/// Those `plugin:prettier/recommended` turns off besides.
const PRETTIER_PLUGIN_OFF: &[&str] = &["arrow-body-style", "prefer-arrow-callback"];

/// ESLint rules the server does not run from an ESLint config, and why.
const SKIPPED_ESLINT_RULES: &[(&str, &str)] = &[("no-undef", "oxc does not read `/* global x */` comments")];

/// ESLint 8 reads these config files in a directory, in this order; the first found is that directory's config.
const ESLINTRC_FILES: &[&str] = &[
    ".eslintrc.js",
    ".eslintrc.cjs",
    ".eslintrc.yaml",
    ".eslintrc.yml",
    ".eslintrc.json",
    ".eslintrc",
];
const OXLINTRC_FILE: &str = ".oxlintrc.json";
/// Flat configs of ESLint 9: code, not read.
const ESLINT_FLAT_FILES: &[&str] = &[
    "eslint.config.js",
    "eslint.config.mjs",
    "eslint.config.cjs",
    "eslint.config.ts",
];
/// Where Odoo keeps its ESLint config (copied to the repository root as `.eslintrc.json` by `enable.sh`).
const ODOO_PROFILE: &str = "addons/web/tooling/_eslintrc.json";
/// Generated files Odoo's `addons/web/tooling/_eslintignore` excludes by name ("blacklist o-spreadsheet lib"), relative
/// to the Odoo root. The rest of that file is a whitelist of the modules Odoo lints (everything else ignored) and the
/// `static/lib` directories, which the server never lints: it is not read.
const ODOO_PROFILE_IGNORES: &[&str] = &["addons/spreadsheet/static/src/o_spreadsheet/o_spreadsheet.js"];

/// Whether a file name is one of the lint configs read here, or one that makes the server fall back:
/// a change of such a file has to drop the cached linters.
pub fn is_lint_config_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name == OXLINTRC_FILE
        || ESLINTRC_FILES.contains(&name)
        || ESLINT_FLAT_FILES.contains(&name)
        || name == "_eslintrc.json"
}

/// The linter of one config, with the files it ignores.
pub struct JsLintSetup {
    linter: Linter,
    ignores: Ignores,
    /// What the config comes from, for logs and tests.
    pub source: String,
    /// `/* eslint rule: off */` in a file turns the rule off there: with an ESLint config, unless `noInlineConfig`
    /// (oxlint does not read these comments).
    inline_config: bool,
    /// `eslint-disable` comments are respected: unless `noInlineConfig`.
    pub disable_directives: bool,
}

impl JsLintSetup {
    /// The rules the `/* eslint rule: off */` comments of a file turn off.
    pub fn rules_off<'t>(&self, block_comments: impl Iterator<Item = &'t str>) -> HashSet<String> {
        if self.inline_config {
            inline_rules_off(block_comments)
        } else {
            HashSet::default()
        }
    }

    pub fn linter(&self) -> &Linter {
        &self.linter
    }

    /// The config's `ignorePatterns` exclude `path` from linting.
    pub fn ignores(&self, path: &Path) -> bool {
        match &self.ignores {
            Ignores::None => false,
            Ignores::Native(matcher) => matcher.should_ignore(path),
            Ignores::Eslint { root, patterns } => {
                let relative = relative_to(path, root);
                let relative: Vec<&str> = relative.iter().map(String::as_str).collect();
                relative.first().is_some_and(|first| *first != "..") && patterns.ignores(&relative)
            }
        }
    }
}

/// The files a config ignores.
enum Ignores {
    None,
    Native(LintIgnoreMatcher),
    /// Patterns relative to `root`.
    Eslint {
        root: PathBuf,
        patterns: IgnorePatterns,
    },
}

/// A config that has been read.
enum Config {
    /// The same for all its files.
    Native(Arc<JsLintSetup>),
    Eslint(Box<EslintConfig>),
}

impl Config {
    fn setup_for(&self, path: &Path) -> Arc<JsLintSetup> {
        match self {
            Config::Native(setup) => setup.clone(),
            Config::Eslint(config) => config.setup_for(path),
        }
    }
}

/// Where the config of a directory comes from, with the workspace folder of the directory (where ESLint would run).
#[derive(Clone, PartialEq, Eq, Hash)]
struct Source {
    kind: SourceKind,
    folder: Option<PathBuf>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum SourceKind {
    /// The file of the `js_lint_config` setting, with the directory that its patterns are relative to.
    Explicit(PathBuf, PathBuf),
    Oxlintrc(PathBuf),
    /// ESLint configs, nearest first, up to the one with `"root": true`.
    Eslintrc(Vec<PathBuf>),
}

#[derive(Default)]
struct State {
    by_dir: HashMap<PathBuf, Arc<Config>>,
    /// `None`: the config could not be used (logged), the fallback applies.
    by_source: HashMap<Source, Option<Arc<Config>>>,
    fallback: Option<Arc<Config>>,
    /// Unreadable configs already logged.
    logged: HashSet<PathBuf>,
    /// The config files read.
    read: HashSet<PathBuf>,
}

/// The lint configurations of a session: resolves the linter of each JS file, see the module doc.
#[derive(Default)]
pub struct JsLint {
    explicit: Option<PathBuf>,
    odoo_path: Option<PathBuf>,
    /// The workspace folders.
    folders: Mutex<Vec<PathBuf>>,
    state: Mutex<State>,
    /// The config files given by [`Self::take_unwatched`].
    announced: Mutex<HashSet<PathBuf>>,
}

impl std::fmt::Debug for JsLint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsLint")
            .field("explicit", &self.explicit)
            .field("odoo_path", &self.odoo_path)
            .finish_non_exhaustive()
    }
}

impl JsLint {
    /// `explicit`: the `js_lint_config` setting; `odoo_path`: where Odoo's profile is looked for.
    pub fn new(explicit: Option<PathBuf>, odoo_path: Option<PathBuf>) -> Self {
        Self {
            explicit,
            odoo_path,
            ..Self::default()
        }
    }

    /// Sets the workspace folders. Whether they are other ones.
    pub fn set_folders(&self, folders: impl IntoIterator<Item = PathBuf>) -> bool {
        let mut folders: Vec<PathBuf> = folders.into_iter().collect();
        folders.sort();
        let changed = {
            let mut known = self.folders.lock().unwrap();
            std::mem::replace(&mut *known, folders.clone()) != folders
        };
        if changed {
            self.clear();
        }
        changed
    }

    /// The workspace folder of `dir`.
    fn folder_of(&self, dir: &Path) -> Option<PathBuf> {
        self.folders
            .lock()
            .unwrap()
            .iter()
            .filter(|folder| dir.starts_with(folder))
            .max_by_key(|folder| folder.components().count())
            .cloned()
    }

    /// Whether a change of `path` changes the lint: one of the names of the configs, or a file read for one (the
    /// `js_lint_config` file, an `extends`).
    pub fn is_config(&self, path: &Path) -> bool {
        is_lint_config_file(path) || self.state.lock().unwrap().read.contains(path)
    }

    /// The config files read that the client is not asked to watch by their names (another name, or outside the
    /// workspace folders), each given once.
    pub fn take_unwatched(&self) -> Vec<PathBuf> {
        let state = self.state.lock().unwrap();
        let mut announced = self.announced.lock().unwrap();
        let watched =
            |file: &Path| is_lint_config_file(file) && file.parent().and_then(|dir| self.folder_of(dir)).is_some();
        state
            .read
            .iter()
            .filter(|file| !watched(file) && announced.insert(file.to_path_buf()))
            .cloned()
            .collect()
    }

    /// Forget every config and linter (a lint config file changed). What was read is known until it is read again, or not.
    pub fn clear(&self) {
        let mut state = self.state.lock().unwrap();
        let read = std::mem::take(&mut state.read);
        *state = State {
            read,
            ..State::default()
        };
    }

    /// The linter for the JS file at `path`.
    pub fn setup_for(&self, path: &Path) -> Arc<JsLintSetup> {
        self.config_for(path).setup_for(path)
    }

    fn config_for(&self, path: &Path) -> Arc<Config> {
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        let folder = self.folder_of(&dir);
        let mut state = self.state.lock().unwrap();
        if let Some(config) = state.by_dir.get(&dir) {
            return config.clone();
        }
        let kind = match &self.explicit {
            Some(file) => {
                // ESLint's `--config` reads them relative to where it runs; a config above the files is as one it finds
                let config_dir = normalize(file.clone()).parent().unwrap_or(Path::new("")).to_path_buf();
                let base = if dir.starts_with(&config_dir) {
                    config_dir
                } else {
                    folder.clone().unwrap_or(config_dir)
                };
                Some(SourceKind::Explicit(file.clone(), base))
            }
            None => discover(&dir, folder.as_deref(), &mut state.logged),
        };
        let source = kind.map(|kind| Source { kind, folder });
        let config = match source {
            Some(source) => {
                let built = match state.by_source.get(&source) {
                    Some(built) => built.clone(),
                    None => {
                        let files = match &source.kind {
                            SourceKind::Explicit(file, _) | SourceKind::Oxlintrc(file) => std::slice::from_ref(file),
                            SourceKind::Eslintrc(chain) => chain,
                        };
                        state.read.extend(files.iter().map(|file| normalize(file.clone())));
                        let built = build_source(&source, &mut state.read).map(Arc::new);
                        state.by_source.insert(source, built.clone());
                        built
                    }
                };
                built.unwrap_or_else(|| self.fallback(&mut state))
            }
            None => self.fallback(&mut state),
        };
        state.by_dir.insert(dir, config.clone());
        config
    }

    /// Odoo's profile, else oxc's default set.
    fn fallback(&self, state: &mut State) -> Arc<Config> {
        if let Some(config) = &state.fallback {
            return config.clone();
        }
        let profile = self.odoo_path.as_deref().and_then(|odoo| {
            let file = odoo.join(ODOO_PROFILE);
            if !file.is_file() {
                return None;
            }
            state.read.insert(normalize(file.clone()));
            build_odoo_profile(&file, odoo, &mut state.read)
        });
        let config = Arc::new(profile.map_or_else(
            || Config::Native(Arc::new(oxc_default())),
            |config| Config::Eslint(Box::new(config)),
        ));
        info!(
            "JS lint: files without a project config use {}",
            match &*config {
                Config::Native(setup) => &setup.source,
                Config::Eslint(config) => &config.source,
            }
        );
        state.fallback = Some(config.clone());
        config
    }
}

/// The nearest project config of `dir`: `.oxlintrc.json`, else the cascade of ESLint configs.
/// `None`: no config, or one that cannot be read before any readable one.
fn discover(dir: &Path, folder: Option<&Path>, logged: &mut HashSet<PathBuf>) -> Option<SourceKind> {
    let eslintrc = |dir: &Path| {
        ESLINTRC_FILES
            .iter()
            .map(|name| dir.join(name))
            .find(|file| file.is_file())
    };
    let mut chain = vec![];
    let mut unreadable = false;
    let mut current = Some(dir);
    while let Some(d) = current {
        current = d.parent();
        if chain.is_empty() && d.join(OXLINTRC_FILE).is_file() {
            return Some(SourceKind::Oxlintrc(d.join(OXLINTRC_FILE)));
        }
        // the home directory is the root of all the projects in it
        if folder != Some(d) && std::env::home_dir().is_some_and(|home| d == home) {
            break;
        }
        if let Some(flat) = ESLINT_FLAT_FILES
            .iter()
            .map(|name| d.join(name))
            .find(|file| file.is_file())
        {
            log_unsupported(&flat, logged);
            unreadable = true;
            break;
        }
        let Some(file) = eslintrc(d) else { continue };
        let Some(config) = read_eslintrc(&file) else {
            log_unsupported(&file, logged);
            unreadable = true;
            break;
        };
        chain.push(file);
        if is_root(&config, chain.last().map_or(d, PathBuf::as_path), 0) == Some(true) {
            break;
        }
    }
    // the personal config, of the projects that have none
    if chain.is_empty()
        && !unreadable
        && let Some(file) = std::env::home_dir().and_then(|home| eslintrc(&home))
        && read_eslintrc(&file).is_some()
    {
        chain.push(file);
    }
    (!chain.is_empty()).then_some(SourceKind::Eslintrc(chain))
}

/// The `root` of a config, else that of the last config it extends which has one.
fn is_root(config: &Value, file: &Path, depth: usize) -> Option<bool> {
    let extended = || {
        string_list(config.get("extends"))
            .into_iter()
            .rev()
            .filter(|path| is_path(path) && depth < 8)
            .find_map(|path| {
                let extended = normalize(file.parent()?.join(path));
                is_root(&read_eslintrc(&extended)?, &extended, depth + 1)
            })
    };
    config.get("root").and_then(Value::as_bool).or_else(extended)
}

/// Whether an entry of `extends` is the path of a config.
fn is_path(extends: &str) -> bool {
    extends.starts_with("./") || extends.starts_with("../") || Path::new(extends).is_absolute()
}

fn log_unsupported(file: &Path, logged: &mut HashSet<PathBuf>) {
    if logged.insert(file.to_path_buf()) {
        warn!(
            "JS lint: {} is not read (only .oxlintrc.json and JSON .eslintrc files are), use .oxlintrc.json",
            file.display()
        );
    }
}

/// An ESLint config in JSON (with comments); `None` for a JS or YAML one, or an invalid one.
fn read_eslintrc(file: &Path) -> Option<Value> {
    let name = file.file_name()?.to_str()?;
    if !(name.ends_with(".json") || name == ".eslintrc") {
        return None;
    }
    read_json(file).filter(Value::is_object)
}

fn read_json(file: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str(&plain_json(&text)).ok()
}

/// Add to `read` the files that an `.oxlintrc.json` extends, and those they extend, as oxlint finds them: also when the
/// config cannot be used, as a change of one of them may make it usable.
fn read_oxlint_extends(file: &Path, depth: usize, read: &mut HashSet<PathBuf>) {
    let Some(config) = read_json(file) else { return };
    let dir = file.parent().unwrap_or(Path::new(""));
    // without a `.` it is the name of a shared config, which oxlint does not read
    for path in string_list(config.get("extends")).iter().filter(|path| path.contains('.')) {
        let extended = normalize(dir.join(path));
        if depth < 8 {
            read_oxlint_extends(&extended, depth + 1, read);
        }
        read.insert(extended);
    }
}

/// The config of `source`. The files it extends are added to `read`.
fn build_source(source: &Source, read: &mut HashSet<PathBuf>) -> Option<Config> {
    let native = |file: &Path, read: &mut HashSet<PathBuf>| {
        read_oxlint_extends(file, 0, read);
        build_oxlintrc(file).map(|setup| Config::Native(Arc::new(setup)))
    };
    let eslint = |chain: &[PathBuf], base: Option<&Path>, read: &mut HashSet<PathBuf>| {
        build_eslintrc(chain, base, source.folder.as_deref(), read).map(|config| Config::Eslint(Box::new(config)))
    };
    match &source.kind {
        SourceKind::Explicit(file, base) => {
            let is_oxlint = file
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.contains("oxlintrc"));
            if is_oxlint {
                native(file, read)
            } else {
                eslint(std::slice::from_ref(file), Some(base), read)
            }
        }
        SourceKind::Oxlintrc(file) => native(file, read),
        SourceKind::Eslintrc(chain) => eslint(chain, None, read),
    }
}

/// oxc's default set: the correctness rules of its default plugins.
fn oxc_default() -> JsLintSetup {
    let mut store = ExternalPluginStore::default();
    let config = ConfigStoreBuilder::default()
        .build(&mut store)
        .expect("failed to build linter config");
    JsLintSetup {
        linter: Linter::new(
            LintOptions::default(),
            ConfigStore::new(config, Default::default(), store),
            None,
        ),
        ignores: Ignores::None,
        source: "oxc's default rules".to_string(),
        inline_config: true,
        disable_directives: true,
    }
}

/// A `.oxlintrc.json` as oxlint reads it: its rules on top of oxc's default set.
fn build_oxlintrc(file: &Path) -> Option<JsLintSetup> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| warn!("JS lint: cannot read {}: {e}", file.display()))
        .ok()?;
    let Ok(mut json) = serde_json::from_str::<Value>(&plain_json(&text)) else {
        warn!("JS lint: {} is not valid JSON, not used", file.display());
        return None;
    };
    let mut skipped = vec![];
    let plugins = json.get("plugins").cloned();
    if let Some(rules) = json.get_mut("rules").and_then(Value::as_object_mut) {
        keep_runnable_rules(rules, plugins.as_ref(), &mut skipped);
    }
    for r#override in json
        .get_mut("overrides")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let plugins = r#override.get("plugins").cloned().or_else(|| plugins.clone());
        if let Some(rules) = r#override.get_mut("rules").and_then(Value::as_object_mut) {
            keep_runnable_rules(rules, plugins.as_ref(), &mut skipped);
        }
    }
    drop_unreadable_overrides(&mut json, file);
    let patterns = string_list(json.get("ignorePatterns"));
    let ignores = match patterns.is_empty() {
        true => Ignores::None,
        false => Ignores::Native(LintIgnoreMatcher::new(
            &patterns,
            file.parent().unwrap_or(Path::new("")),
            vec![],
        )),
    };
    let setup = build_setup(&json, file, false, ignores, format!("{}", file.display()));
    log_built(file, &skipped, setup.is_some());
    setup
}

/// A cascade of ESLint configs (nearest first), or one whose patterns are relative to `base`. `folder`: the workspace
/// folder, that the files ESLint ignores by default are of. The files extended are added to `read`.
fn build_eslintrc(
    chain: &[PathBuf],
    base: Option<&Path>,
    folder: Option<&Path>,
    read: &mut HashSet<PathBuf>,
) -> Option<EslintConfig> {
    let farthest = base.or_else(|| chain.last()?.parent())?;
    let folder = folder.unwrap_or(farthest);
    let root_dir = common_ancestor(farthest, folder);
    let source = chain
        .iter()
        .map(|f| f.display().to_string())
        .collect::<Vec<_>>()
        .join(" + ");
    let mut config = EslintConfig::new(chain[0].clone(), root_dir, source);
    let mut dots = folder.to_path_buf();
    let mut readable = true;
    for file in chain.iter().rev() {
        let Some(json) = read_eslintrc(file) else {
            warn!("JS lint: {} is not a JSON ESLint config, not used", file.display());
            readable = false;
            continue;
        };
        let base_dir = base.or_else(|| file.parent()).unwrap_or(Path::new(""));
        let before = config.elements.len();
        config.read(&json, file, base_dir, &[], 0);
        if config.elements[before..]
            .iter()
            .any(|element| !element.ignore_patterns.is_empty())
        {
            dots = common_ancestor(&dots, base_dir);
        }
    }
    // watched also when the config cannot be used
    read.extend(std::mem::take(&mut config.files));
    if !readable {
        return None;
    }
    let rebased = |patterns: &[&str], base: &Path| {
        patterns
            .iter()
            .map(|pattern| rebase_ignore(pattern, base, &config.root_dir))
            .collect::<Vec<String>>()
    };
    config.ignored = [rebased(ESLINT_DOT_IGNORES, &dots), rebased(ESLINT_IGNORES, folder)].concat();
    config.prepared()
}

/// The directory that both are in.
fn common_ancestor(a: &Path, b: &Path) -> PathBuf {
    a.components()
        .zip(b.components())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a)
        .collect()
}

/// Odoo's `_eslintrc.json`, translated, limited to the rules of oxc's default set, at warning severity, ignoring
/// [`ODOO_PROFILE_IGNORES`] under `odoo_path`.
fn build_odoo_profile(file: &Path, odoo_path: &Path, read: &mut HashSet<PathBuf>) -> Option<EslintConfig> {
    let json = read_eslintrc(file)?;
    let mut config = EslintConfig::new(
        file.to_path_buf(),
        odoo_path.to_path_buf(),
        format!("Odoo's profile {}", file.display()),
    );
    config.limited_to = Some(default_rule_ids());
    config.ignored = ODOO_PROFILE_IGNORES.iter().map(|pattern| pattern.to_string()).collect();
    config.read(&json, file, file.parent().unwrap_or(Path::new("")), &[], 0);
    read.extend(std::mem::take(&mut config.files));
    config.prepared()
}

fn log_built(file: &Path, skipped: &[String], ok: bool) {
    if !ok {
        return;
    }
    if skipped.is_empty() {
        info!("JS lint: using {}", file.display());
    } else {
        info!(
            "JS lint: using {}; rules not run: {}",
            file.display(),
            skipped.join(", ")
        );
    }
}

fn build_setup(json: &Value, path: &Path, start_empty: bool, ignores: Ignores, source: String) -> Option<JsLintSetup> {
    let mut oxlintrc = Oxlintrc::from_json_value(json)
        .map_err(|e| warn!("JS lint: {} is not a valid config, not used: {e}", path.display()))
        .ok()?;
    oxlintrc.path = path.to_path_buf();
    let mut store = ExternalPluginStore::default();
    let config = ConfigStoreBuilder::from_oxlintrc(start_empty, oxlintrc, None, &mut store, None)
        .and_then(|builder| builder.build(&mut store))
        .map_err(|e| warn!("JS lint: {} cannot be used: {e}", path.display()))
        .ok()?;
    Some(JsLintSetup {
        linter: Linter::new(
            LintOptions::default(),
            ConfigStore::new(config, Default::default(), store),
            None,
        ),
        ignores,
        source,
        // those that start from no rule are translated from ESLint
        inline_config: start_empty,
        disable_directives: true,
    })
}

/// Drop the patterns of the overrides oxc cannot read (`[bad`), the overrides left without files or that cannot be
/// read for another reason: not the whole config.
fn drop_unreadable_overrides(json: &mut Value, path: &Path) {
    let Some(overrides) = json.get_mut("overrides").and_then(Value::as_array_mut) else {
        return;
    };
    let readable = |r#override: &Value| Oxlintrc::from_json_value(&json!({ "overrides": [r#override] })).is_ok();
    overrides.retain_mut(|r#override| {
        if readable(r#override) {
            return true;
        }
        for key in ["files", "excludeFiles"] {
            if let Some(patterns) = r#override.get_mut(key).and_then(Value::as_array_mut) {
                patterns.retain(|pattern| {
                    let keep = readable(&json!({ "files": [pattern] }));
                    if !keep {
                        warn!(
                            "JS lint: {}: the pattern {pattern} of an override cannot be read, not used",
                            path.display()
                        );
                    }
                    keep
                });
            }
        }
        let keep = r#override
            .get("files")
            .and_then(Value::as_array)
            .is_some_and(|files| !files.is_empty())
            && readable(r#override);
        if !keep {
            warn!("JS lint: {}: an override cannot be read, not used", path.display());
        }
        keep
    });
}

/// The (plugin, rule) of every rule in oxc's default set.
fn default_rule_ids() -> HashSet<(&'static str, &'static str)> {
    let mut store = ExternalPluginStore::default();
    ConfigStoreBuilder::default()
        .build(&mut store)
        .map(|config| {
            config
                .rules()
                .iter()
                .map(|(rule, _)| (rule.plugin_name(), rule.name()))
                .collect()
        })
        .unwrap_or_default()
}

/// The (plugin, rule) oxc runs for `name` with the options of `value`; `Ok(None)`: a rule of a plugin that is
/// not enabled; `Err`: a rule oxc does not have, or options it rejects.
fn rule_identity(
    name: &str,
    value: &Value,
    plugins: Option<&Value>,
) -> Result<Option<(&'static str, &'static str)>, String> {
    // the severity is replaced below: whether oxc reads the one given
    Oxlintrc::from_json_value(&json!({ "rules": { name: value } })).map_err(|e| e.to_string())?;
    let mut value = value.clone();
    set_severity(&mut value, "warn");
    let mut json = json!({ "rules": { name: value } });
    if let Some(plugins) = plugins {
        json["plugins"] = plugins.clone();
    }
    let oxlintrc = Oxlintrc::from_json_value(&json).map_err(|e| e.to_string())?;
    let mut store = ExternalPluginStore::default();
    let config = ConfigStoreBuilder::from_oxlintrc(true, oxlintrc, None, &mut store, None)
        .and_then(|builder| builder.build(&mut store))
        .map_err(|e| e.to_string())?;
    Ok(config
        .rules()
        .first()
        .map(|(rule, _)| (rule.plugin_name(), rule.name())))
}

/// Drop the rules oxc cannot run (unknown, or options it rejects), noting them in `skipped`.
fn keep_runnable_rules(rules: &mut Map<String, Value>, plugins: Option<&Value>, skipped: &mut Vec<String>) {
    rules.retain(|name, value| match rule_identity(name, value, plugins) {
        Ok(_) => true,
        Err(_) => {
            skipped.push(name.clone());
            false
        }
    });
}

/// The files an `overrides` entry holds for.
struct Criteria {
    /// The directory the patterns are relative to.
    base: PathBuf,
    files: Vec<Minimatch>,
    excluded: Vec<Minimatch>,
}

impl Criteria {
    fn new(r#override: &Value, base: &Path) -> Option<Self> {
        let patterns = |key| {
            string_list(r#override.get(key))
                .iter()
                .map(|pattern| Minimatch::new(pattern))
                .collect::<Vec<_>>()
        };
        let criteria = Self {
            base: base.to_path_buf(),
            files: patterns("files"),
            excluded: patterns("excludedFiles"),
        };
        (!criteria.files.is_empty()).then_some(criteria)
    }

    fn holds_for(&self, path: &Path) -> bool {
        let relative = relative_to(path, &self.base);
        let relative: Vec<&str> = relative.iter().map(String::as_str).collect();
        self.files.iter().any(|pattern| pattern.matches(&relative))
            && !self.excluded.iter().any(|pattern| pattern.matches(&relative))
    }
}

/// The segments of `path` relative to the directory `base`.
fn relative_to(path: &Path, base: &Path) -> Vec<String> {
    let (path, base): (Vec<_>, Vec<_>) = (path.components().collect(), base.components().collect());
    let common = path.iter().zip(&base).take_while(|(a, b)| a == b).count();
    std::iter::repeat_n("..".to_string(), base.len() - common)
        .chain(
            path[common..]
                .iter()
                .map(|part| part.as_os_str().to_string_lossy().into_owned()),
        )
        .collect()
}

/// A part of an ESLint config that holds for the same files (an element of ESLint's `ConfigArray`).
#[derive(Default)]
struct Element {
    /// The files have to satisfy all of them.
    criteria: Vec<Arc<Criteria>>,
    rules: Map<String, Value>,
    env: Map<String, Value>,
    globals: Map<String, Value>,
    plugins: Vec<String>,
    /// Relative to the root directory of the config.
    ignore_patterns: Vec<String>,
    no_inline_config: Option<bool>,
}

/// A cascade of ESLint configs: the later elements win.
struct EslintConfig {
    elements: Vec<Element>,
    /// The nearest config.
    path: PathBuf,
    /// The directory that all the patterns of files to ignore are relative to.
    root_dir: PathBuf,
    /// The files ignored before `ignorePatterns`.
    ignored: Vec<String>,
    /// The files extended.
    files: Vec<PathBuf>,
    source: String,
    /// Odoo's profile: only these rules, at warning severity.
    limited_to: Option<HashSet<(&'static str, &'static str)>>,
    skipped: Vec<String>,
    /// The linters of the sets of elements asked so far.
    built: Mutex<HashMap<Vec<usize>, Arc<JsLintSetup>>>,
    /// Whether oxc can run a rule with its options.
    runnable: Mutex<HashMap<String, bool>>,
}

/// What ESLint ignores by default.
const ESLINT_IGNORES: &[&str] = &["/**/node_modules/*"];
/// The same, in the directory that the folder and the configs with `ignorePatterns` are in.
const ESLINT_DOT_IGNORES: &[&str] = &[".*", "!.eslintrc.*"];

impl EslintConfig {
    fn new(path: PathBuf, root_dir: PathBuf, source: String) -> Self {
        Self {
            elements: vec![],
            path,
            root_dir,
            ignored: vec![],
            files: vec![],
            source,
            limited_to: None,
            skipped: vec![],
            built: Mutex::default(),
            runnable: Mutex::default(),
        }
    }

    /// Read one config, after those it extends. `base_dir`: the directory its patterns are relative to, that of the config
    /// of the cascade that extends it. `criteria`: the files it is limited to.
    fn read(&mut self, config: &Value, file: &Path, base_dir: &Path, criteria: &[Arc<Criteria>], depth: usize) {
        let dir = file.parent().unwrap_or(Path::new(""));
        let of_rules = |rules: Map<String, Value>| Element {
            criteria: criteria.to_vec(),
            rules,
            ..Default::default()
        };
        for extend in string_list(config.get("extends")) {
            match extend.as_str() {
                "eslint:recommended" => {
                    self.elements.push(of_rules(
                        ESLINT8_RECOMMENDED
                            .iter()
                            .map(|rule| (rule.to_string(), json!("error")))
                            .collect(),
                    ));
                }
                "prettier"
                | "eslint-config-prettier"
                | "plugin:prettier/recommended"
                | "plugin:eslint-plugin-prettier/recommended" => {
                    let of_plugin = if extend.starts_with("plugin:") {
                        PRETTIER_PLUGIN_OFF
                    } else {
                        &[]
                    };
                    self.elements.push(of_rules(
                        PRETTIER_OFF
                            .iter()
                            .chain(of_plugin)
                            .map(|rule| (rule.to_string(), json!("off")))
                            .collect(),
                    ));
                }
                path if is_path(path) && depth < 8 => {
                    let extended = normalize(dir.join(path));
                    self.files.push(extended.clone());
                    match read_eslintrc(&extended) {
                        Some(extended_config) => self.read(&extended_config, &extended, base_dir, criteria, depth + 1),
                        None => self.skipped.push(format!("extends {path} (not a JSON ESLint config)")),
                    }
                }
                other => self.skipped.push(format!("extends {other}")),
            }
        }
        let mut element = of_rules(
            config
                .get("rules")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
        );
        merge_object(&mut element.env, config.get("env"), |v| v.is_boolean());
        merge_object(&mut element.globals, config.get("globals"), valid_global);
        element.plugins = string_list(config.get("plugins"))
            .into_iter()
            .filter(|plugin| LintPlugins::try_from(plugin.as_str()).is_ok())
            .collect();
        element.ignore_patterns = string_list(config.get("ignorePatterns"))
            .iter()
            .map(|pattern| rebase_ignore(pattern, base_dir, &self.root_dir))
            .collect();
        element.no_inline_config = config.get("noInlineConfig").and_then(Value::as_bool);
        self.elements.push(element);
        for r#override in config.get("overrides").and_then(Value::as_array).into_iter().flatten() {
            if let Some(own) = Criteria::new(r#override, base_dir)
                && depth < 8
            {
                let criteria: Vec<_> = criteria.iter().cloned().chain([Arc::new(own)]).collect();
                self.read(r#override, file, base_dir, &criteria, depth + 1);
            }
        }
    }

    /// The config with the linter of the files no override holds for; `None` when oxc cannot read it.
    fn prepared(mut self) -> Option<Self> {
        let mut skipped = std::mem::take(&mut self.skipped);
        // all the rules that are not run, those of overrides too
        for element in &self.elements {
            self.oxlintrc(&[element], &mut skipped);
        }
        let mut seen = HashSet::default();
        skipped.retain(|rule| seen.insert(rule.clone()));
        let elements: Vec<usize> = (0..self.elements.len())
            .filter(|index| self.elements[*index].criteria.is_empty())
            .collect();
        let setup = Arc::new(self.build(&elements)?);
        log_built(&self.path, &skipped, true);
        self.built.lock().unwrap().insert(elements, setup);
        Some(self)
    }

    /// The linter of the file at `path`: of the elements that hold for it.
    fn setup_for(&self, path: &Path) -> Arc<JsLintSetup> {
        let elements: Vec<usize> = (0..self.elements.len())
            .filter(|index| {
                self.elements[*index]
                    .criteria
                    .iter()
                    .all(|criteria| criteria.holds_for(path))
            })
            .collect();
        let mut built = self.built.lock().unwrap();
        if let Some(setup) = built.get(&elements) {
            return setup.clone();
        }
        let setup = match self.build(&elements) {
            Some(setup) => Arc::new(setup),
            None => Arc::new(oxc_default()),
        };
        built.insert(elements, setup.clone());
        setup
    }

    fn build(&self, elements: &[usize]) -> Option<JsLintSetup> {
        let elements: Vec<&Element> = elements.iter().map(|index| &self.elements[*index]).collect();
        let json = self.oxlintrc(&elements, &mut vec![]);
        let of_config = elements
            .iter()
            .filter(|_| self.limited_to.is_none())
            .flat_map(|element| &element.ignore_patterns);
        let patterns = IgnorePatterns::new(self.ignored.iter().chain(of_config).map(String::as_str));
        let no_inline_config = elements
            .iter()
            .rev()
            .find_map(|element| element.no_inline_config)
            .unwrap_or(false);
        build_setup(
            &json,
            &self.path,
            true,
            Ignores::Eslint {
                root: self.root_dir.clone(),
                patterns,
            },
            self.source.clone(),
        )
        .map(|setup| JsLintSetup {
            inline_config: !no_inline_config,
            disable_directives: !no_inline_config,
            ..setup
        })
    }

    /// The oxlint config of `elements`: ESLint's rule semantics made explicit, the rules oxc cannot run dropped and noted
    /// in `skipped`.
    fn oxlintrc(&self, elements: &[&Element], skipped: &mut Vec<String>) -> Value {
        let (mut rules, mut env, mut globals) = (Map::new(), Map::new(), Map::new());
        let mut plugins: Vec<Value> = ["unicorn", "typescript", "oxc"].iter().map(|p| json!(p)).collect();
        for element in elements {
            for (name, value) in &element.rules {
                merge_rule(&mut rules, name, value);
            }
            env.extend(element.env.clone());
            globals.extend(element.globals.clone());
            for plugin in &element.plugins {
                if !plugins.iter().any(|known| known == plugin) {
                    plugins.push(json!(plugin));
                }
            }
        }
        let plugins = Value::Array(plugins);
        for (rule, reason) in SKIPPED_ESLINT_RULES {
            if rules
                .remove(*rule)
                .is_some_and(|v| severity(&v).is_some_and(|s| s != "off"))
            {
                skipped.push(format!("{rule} ({reason})"));
            }
        }
        for value in rules.values_mut() {
            normalize_severity(value);
        }
        if let Some(value) = rules.get_mut("no-unused-vars") {
            eslint8_no_unused_vars(value);
        }
        rules.retain(|name, value| {
            let enabled = severity(value).is_some_and(|s| s != "off");
            match &self.limited_to {
                Some(limited_to) => {
                    let keep = enabled
                        && rule_identity(name, value, Some(&plugins))
                            .ok()
                            .flatten()
                            .is_some_and(|id| limited_to.contains(&id));
                    if keep {
                        set_severity(value, "warn");
                    } else if enabled {
                        skipped.push(format!("{name} (not in oxc's default set)"));
                    }
                    keep
                }
                None => {
                    let mut runnable = self.runnable.lock().unwrap();
                    let keep = *runnable
                        .entry(format!("{name} {value} {plugins}"))
                        .or_insert_with(|| rule_identity(name, value, Some(&plugins)).is_ok());
                    if !keep {
                        skipped.push(name.clone());
                    }
                    keep
                }
            }
        });
        json!({ "plugins": plugins, "env": env, "globals": globals, "rules": rules })
    }
}

/// A pattern of `ignorePatterns` in `base_dir`, relative to `root_dir`, as ESLint rebases it.
fn rebase_ignore(pattern: &str, base_dir: &Path, root_dir: &Path) -> String {
    let Some(prefix) = base_dir
        .strip_prefix(root_dir)
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .filter(|prefix| !prefix.is_empty())
    else {
        return pattern.to_string();
    };
    let (head, body) = match pattern.strip_prefix('!') {
        Some(body) => ("!", body),
        None => ("", pattern),
    };
    if body.starts_with('/') {
        format!("{head}/{prefix}{body}")
    } else {
        format!("{head}/{prefix}/**/{body}")
    }
}

/// ESLint 8 does not check caught errors unless asked (`caughtErrors: "none"`), oxc does by default.
fn eslint8_no_unused_vars(value: &mut Value) {
    let Some(sev) = severity(value) else { return };
    let mut options = match value.as_array().and_then(|a| a.get(1)) {
        Some(Value::Object(options)) => options.clone(),
        Some(Value::String(vars)) => Map::from_iter([("vars".to_string(), json!(vars))]),
        _ => Map::new(),
    };
    options.entry("caughtErrors").or_insert(json!("none"));
    *value = json!([sev, Value::Object(options)]);
}

/// ESLint merges the rule of a later config over the earlier one: a bare severity keeps the earlier options.
fn merge_rule(rules: &mut Map<String, Value>, name: &str, value: &Value) {
    let merged = match (rules.get(name), value) {
        (Some(Value::Array(old)), value) if old.len() > 1 && value.as_array().is_none_or(|value| value.len() == 1) => {
            let mut merged = old.clone();
            merged[0] = value.get(0).unwrap_or(value).clone();
            Value::Array(merged)
        }
        _ => value.clone(),
    };
    rules.insert(name.to_string(), merged);
}

fn merge_object(into: &mut Map<String, Value>, from: Option<&Value>, valid: impl Fn(&Value) -> bool) {
    for (key, value) in from.and_then(Value::as_object).into_iter().flatten() {
        if valid(value) {
            into.insert(key.clone(), value.clone());
        }
    }
}

fn valid_global(value: &Value) -> bool {
    value.is_boolean()
        || value
            .as_str()
            .is_some_and(|s| matches!(s, "readonly" | "readable" | "writable" | "writeable" | "off"))
}

/// A string or a list of strings.
fn string_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => vec![],
    }
}

/// `"off"`, `"warn"` or `"error"`, from a rule's setting.
fn severity(value: &Value) -> Option<&'static str> {
    match value {
        Value::Array(items) => items.first().and_then(severity),
        Value::Number(n) => match n.as_u64()? {
            0 => Some("off"),
            1 => Some("warn"),
            2 => Some("error"),
            _ => None,
        },
        // ESLint reads them in any case
        Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "off" | "0" | "allow" => Some("off"),
            "warn" | "1" => Some("warn"),
            "error" | "2" | "deny" => Some("error"),
            _ => None,
        },
        _ => None,
    }
}

fn normalize_severity(value: &mut Value) {
    if let Some(sev) = severity(value) {
        set_severity(value, sev);
    }
}

fn set_severity(value: &mut Value, sev: &str) {
    match value {
        Value::Array(items) if !items.is_empty() => items[0] = json!(sev),
        _ => *value = json!(sev),
    }
}

/// The rules turned off by the comments `/* eslint no-console: "off", no-debugger: 0 */`: the last one that names a
/// rule tells. A comment that cannot be read is ignored, as in ESLint.
fn inline_rules_off<'t>(block_comments: impl Iterator<Item = &'t str>) -> HashSet<String> {
    static DESCRIPTION: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\s-{2,}\s").unwrap());
    let mut off = HashSet::default();
    for comment in block_comments {
        let Some(config) = comment
            .trim_start()
            .strip_prefix("eslint")
            .filter(|config| config.starts_with(char::is_whitespace))
        else {
            continue;
        };
        // `-- why`
        let config = DESCRIPTION
            .find(config)
            .map_or(config, |end| &config[..end.start()])
            .trim();
        for (rule, is_off) in inline_settings(config)
            .or_else(|| inline_settings_json(config))
            .unwrap_or_default()
        {
            if is_off {
                off.insert(rule);
            } else {
                off.remove(&rule);
            }
        }
    }
    off
}

/// The rules of a comment, and whether it turns them off; `None` when it cannot be read or a severity is not one.
fn inline_settings(config: &str) -> Option<Vec<(String, bool)>> {
    let config = config
        .strip_prefix('{')
        .and_then(|inner| inner.strip_suffix('}'))
        .unwrap_or(config);
    split_entries(config)?
        .into_iter()
        .filter(|entry| !entry.trim().is_empty())
        .map(|entry| {
            let (rule, setting) = entry.split_once(':')?;
            let setting = setting.trim().trim_start_matches('[').split([',', ']']).next()?.trim();
            let name = setting.trim_matches(['"', '\'']);
            let severity = match name.to_lowercase().as_str() {
                "off" => 0.0,
                "warn" => 1.0,
                "error" => 2.0,
                _ => setting
                    .parse::<f64>()
                    .ok()
                    .filter(|severity| [0.0, 1.0, 2.0].contains(severity))?,
            };
            Some((rule.trim().trim_matches(['"', '\'']).to_string(), severity == 0.0))
        })
        .collect()
}

/// The same for a comment that is JSON but for the quotes of its names: only the settings that are not a severity are
/// ignored.
fn inline_settings_json(config: &str) -> Option<Vec<(String, bool)>> {
    static NAME: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#"(^|[^-a-zA-Z0-9/])([-a-zA-Z0-9/]+):"#).unwrap());
    let json = format!("{{{}}}", NAME.replace_all(config, "${1}\"${2}\":"));
    let json = serde_json::from_str::<Map<String, Value>>(&json).ok()?;
    Some(
        json.into_iter()
            .filter_map(|(rule, value)| {
                let is_off = match value.get(0).unwrap_or(&value) {
                    Value::String(name) => {
                        ["off", "warn", "error"]
                            .iter()
                            .position(|known| name.eq_ignore_ascii_case(known))?
                            == 0
                    }
                    severity => {
                        severity
                            .as_f64()
                            .filter(|severity| [0.0, 1.0, 2.0].contains(severity))?
                            == 0.0
                    }
                };
                Some((rule, is_off))
            })
            .collect(),
    )
}

/// `a: 0, b: [1, {c: 2}]` at the commas that separate the rules; `None` when a bracket or a quote is not closed.
fn split_entries(config: &str) -> Option<Vec<&str>> {
    let (mut entries, mut start, mut depth, mut quote) = (vec![], 0, 0usize, None);
    for (index, c) in config.char_indices() {
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '[' | '{') => depth += 1,
            (None, ']' | '}') => depth = depth.checked_sub(1)?,
            (None, ',') if depth == 0 => {
                entries.push(&config[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    entries.push(&config[start..]);
    (depth == 0 && quote.is_none()).then_some(entries)
}

/// JSON as ESLint and oxlint accept it (a byte order mark, comments, trailing commas), made plain JSON.
fn plain_json(text: &str) -> String {
    let text = strip_json_comments(text.trim_start_matches('\u{feff}'));
    let mut out = String::with_capacity(text.len());
    let (mut in_string, mut escaped) = (false, false);
    for (index, c) in text.char_indices() {
        if in_string {
            in_string = escaped || c != '"';
            escaped = !escaped && c == '\\';
        } else if c == '"' {
            in_string = true;
        } else if c == ',' && text[index + 1..].trim_start().starts_with(['}', ']']) {
            continue;
        }
        out.push(c);
    }
    out
}

/// JSON with `//` and `/* */` comments, as ESLint and oxlint accept it, made plain JSON.
fn strip_json_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(escaped) = chars.next() {
                    out.push(escaped);
                }
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                while chars.peek().is_some_and(|&n| n != '\n') {
                    chars.next();
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut previous = ' ';
                for n in chars.by_ref() {
                    if previous == '*' && n == '/' {
                        break;
                    }
                    previous = n;
                }
                out.push(' ');
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_strip_json_comments() {
        let text = "{\n// a\n\"a\": \"//not\", /* b */ \"b\": \"/*x*/\"\n}";
        let value: Value = serde_json::from_str(&strip_json_comments(text)).unwrap();
        assert_eq!(value, json!({"a": "//not", "b": "/*x*/"}));
    }

    #[test]
    fn test_plain_json() {
        let text = "\u{feff}{\"a\": [1, 2, ], // c,}\n \"b\": \",}\\\",]\",\n}";
        let value: Value = serde_json::from_str(&plain_json(text)).unwrap();
        assert_eq!(value, json!({"a": [1, 2], "b": ",}\",]"}));
    }

    #[test]
    fn test_inline_rules_off() {
        let off = |comments: &[&str]| {
            let mut rules: Vec<String> = inline_rules_off(comments.iter().copied()).into_iter().collect();
            rules.sort();
            rules
        };
        assert_eq!(
            off(&[" eslint no-console: \"off\", no-debugger: 0 "]),
            ["no-console", "no-debugger"]
        );
        assert_eq!(
            off(&["eslint 'no-empty': ['off', {a: [1, 2]}], no-undef: [2, {b: 0}], \"curly\": 0 -- no-var: 0"]),
            ["curly", "no-empty"]
        );
        assert_eq!(off(&[" eslint\n no-console: off,\n"]), ["no-console"]);
        assert_eq!(off(&[" eslint no-console: off", " eslint no-console: error "]), [""; 0]);
        assert_eq!(
            off(&[" eslint no-debugger: OFF\n-- why, no-console: off"]),
            ["no-debugger"]
        );
        assert_eq!(
            off(&[" eslint no-debugger: off --- why ", " eslint {\"no-var\": \"off\"} "]),
            ["no-debugger", "no-var"]
        );
        assert_eq!(
            off(&[
                " eslint no-debugger: off, garbage",
                " eslint a: off ] , b: off",
                " eslint c: \"off'"
            ]),
            [""; 0]
        );
        assert_eq!(
            off(&[
                " eslint no-var: off, no-debugger: 7",
                " eslint no-debugger: 0, no-console: true "
            ]),
            ["no-debugger"]
        );
        assert_eq!(
            off(&[" eslint no-debugger: 0.0, no-var: \"0\" ", " eslint no-empty: 0.0 "]),
            ["no-debugger", "no-empty"]
        );
        assert_eq!(
            off(&[
                " eslint-disable no-console: off",
                " eslintish no-console: off",
                " global a: off "
            ]),
            [""; 0]
        );
    }

    #[test]
    fn test_merge_rule_keeps_options() {
        let mut rules = Map::new();
        merge_rule(&mut rules, "no-unused-vars", &json!(["error", {"args": "none"}]));
        merge_rule(&mut rules, "no-unused-vars", &json!("warn"));
        assert_eq!(rules["no-unused-vars"], json!(["warn", {"args": "none"}]));
        merge_rule(&mut rules, "no-unused-vars", &json!([0]));
        assert_eq!(rules["no-unused-vars"], json!([0, {"args": "none"}]));
    }

    #[test]
    fn test_rebase_ignore() {
        let rebased = |pattern| rebase_ignore(pattern, Path::new("/repo/sub"), Path::new("/repo"));
        assert_eq!(
            ["a.js", "/a.js", "!a.js", "!/a.js", "x/a.js"].map(rebased),
            [
                "/sub/**/a.js",
                "/sub/a.js",
                "!/sub/**/a.js",
                "!/sub/a.js",
                "/sub/**/x/a.js"
            ]
        );
        assert_eq!(
            rebase_ignore("x/a.js", Path::new("/repo"), Path::new("/repo")),
            "x/a.js"
        );
    }
}
