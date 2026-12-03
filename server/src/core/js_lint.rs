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
//! other JSON configs), `env`, `globals`, `plugins` that oxc has built in, `overrides` (`files`,
//! `excludedFiles`, `rules`, `env`, `globals`) and `ignorePatterns`. Everything else is ignored:
//! shared configs in `extends` (`plugin:x/y`, `eslint-config-x`, `eslint:all`), `parser`,
//! `parserOptions`, `settings`, `.eslintignore`, `package.json#eslintConfig`. A rule oxc does not
//! have (`no-dupe-args`, `no-restricted-syntax`, `prettier/prettier`...), or whose options it
//! rejects, is skipped with a log line; so is `no-undef`, which oxc runs without the
//! `/* global x */` comments ESLint reads (false reports). Configs that are code or YAML
//! (`.eslintrc.js`, `.eslintrc.cjs`, `.eslintrc.yaml`, `.eslintrc.yml`, `eslint.config.*`) are not
//! read: the file falls back to Odoo's profile.
//!
//! A linter is built once per config (cached by the config files it comes from), and the
//! config of a directory is looked up once; [`JsLint::clear`] forgets both when a config file changes.

use crate::core::js_import_graph::normalize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use oxc_linter::{ConfigStore, ConfigStoreBuilder, ExternalPluginStore, LintIgnoreMatcher, LintOptions, LintPlugins, Linter, Oxlintrc};
use serde_json::{Map, Value, json};
use tracing::{info, warn};

use crate::utils::{HashMap, HashSet};

/// The rules of `eslint:recommended` in ESLint 8 (`@eslint/js` 8.57), the version Odoo pins.
/// `no-extra-semi` and `no-mixed-spaces-and-tabs` are formatting rules (`prettier` turns them off) and oxc has neither.
const ESLINT8_RECOMMENDED: &[&str] = &[
    "constructor-super", "for-direction", "getter-return", "no-async-promise-executor", "no-case-declarations",
    "no-class-assign", "no-compare-neg-zero", "no-cond-assign", "no-const-assign", "no-constant-condition",
    "no-control-regex", "no-debugger", "no-delete-var", "no-dupe-args", "no-dupe-class-members", "no-dupe-else-if",
    "no-dupe-keys", "no-duplicate-case", "no-empty", "no-empty-character-class", "no-empty-pattern", "no-ex-assign",
    "no-extra-boolean-cast", "no-extra-semi", "no-fallthrough", "no-func-assign", "no-global-assign",
    "no-import-assign", "no-inner-declarations", "no-invalid-regexp", "no-irregular-whitespace",
    "no-loss-of-precision", "no-misleading-character-class", "no-mixed-spaces-and-tabs", "no-new-symbol",
    "no-nonoctal-decimal-escape", "no-obj-calls", "no-octal", "no-prototype-builtins", "no-redeclare",
    "no-regex-spaces", "no-self-assign", "no-setter-return", "no-shadow-restricted-names", "no-sparse-arrays",
    "no-this-before-super", "no-undef", "no-unexpected-multiline", "no-unreachable", "no-unsafe-finally",
    "no-unsafe-negation", "no-unsafe-optional-chaining", "no-unused-labels", "no-unused-vars",
    "no-useless-backreference", "no-useless-catch", "no-useless-escape", "no-with", "require-yield", "use-isnan",
    "valid-typeof",
];

/// The rules `eslint-config-prettier` (`extends: prettier`, `plugin:prettier/recommended`) turns off that oxc
/// may run: formatting is Prettier's job.
const PRETTIER_OFF: &[&str] = &[
    "curly", "no-unexpected-multiline", "no-extra-semi", "no-mixed-spaces-and-tabs", "arrow-body-style",
    "prefer-arrow-callback", "unicorn/empty-brace-spaces", "unicorn/no-nested-ternary", "unicorn/number-literal-case",
];

/// ESLint rules the server does not run from an ESLint config, and why.
const SKIPPED_ESLINT_RULES: &[(&str, &str)] = &[
    ("no-undef", "oxc does not read `/* global x */` comments"),
];

/// ESLint 8 reads these config files in a directory, in this order; the first found is that directory's config.
const ESLINTRC_FILES: &[&str] = &[".eslintrc.js", ".eslintrc.cjs", ".eslintrc.yaml", ".eslintrc.yml", ".eslintrc.json", ".eslintrc"];
const OXLINTRC_FILE: &str = ".oxlintrc.json";
/// Flat configs of ESLint 9: code, not read.
const ESLINT_FLAT_FILES: &[&str] = &["eslint.config.js", "eslint.config.mjs", "eslint.config.cjs", "eslint.config.ts"];
/// Where Odoo keeps its ESLint config (copied to the repository root as `.eslintrc.json` by `enable.sh`).
const ODOO_PROFILE: &str = "addons/web/tooling/_eslintrc.json";
/// Generated files Odoo's `addons/web/tooling/_eslintignore` excludes by name ("blacklist o-spreadsheet lib"), relative
/// to the Odoo root. The rest of that file is a whitelist of the modules Odoo lints (everything else ignored) and the
/// `static/lib` directories, which the server never lints: it is not read.
const ODOO_PROFILE_IGNORES: &[&str] = &["addons/spreadsheet/static/src/o_spreadsheet/o_spreadsheet.js"];

/// Whether a file name is one of the lint configs read here, or one that makes the server fall back:
/// a change of such a file has to drop the cached linters.
pub fn is_lint_config_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    name == OXLINTRC_FILE || ESLINTRC_FILES.contains(&name) || ESLINT_FLAT_FILES.contains(&name) || name == "_eslintrc.json"
}

/// The linter of one config, with the files it ignores.
pub struct JsLintSetup {
    linter: Linter,
    ignores: Vec<LintIgnoreMatcher>,
    /// The config files read besides those `is_lint_config_file` knows by their name (`extends`).
    files: Vec<PathBuf>,
    /// What the config comes from, for logs and tests.
    pub source: String,
    /// `/* eslint rule: off */` in a file turns the rule off there: with an ESLint config, unless `noInlineConfig`
    /// (oxlint does not read these comments).
    inline_config: bool,
    /// The files of the overrides with `noInlineConfig`.
    no_inline_config: Vec<LintIgnoreMatcher>,
}

impl JsLintSetup {
    /// The rules the `/* eslint rule: off */` comments of a file turn off.
    pub fn rules_off<'t>(&self, path: &Path, block_comments: impl Iterator<Item = &'t str>) -> HashSet<String> {
        if self.inline_config && !self.no_inline_config.iter().any(|files| files.should_ignore(path)) { inline_rules_off(block_comments) } else { HashSet::default() }
    }

    pub fn linter(&self) -> &Linter {
        &self.linter
    }

    /// The config's `ignorePatterns` exclude `path` from linting.
    pub fn ignores(&self, path: &Path) -> bool {
        self.ignores.iter().any(|m| m.should_ignore(path))
    }
}

/// Where the config of a directory comes from.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Source {
    Explicit(PathBuf),
    Oxlintrc(PathBuf),
    /// ESLint configs, nearest first, up to the one with `"root": true`.
    Eslintrc(Vec<PathBuf>),
}

#[derive(Default)]
struct State {
    by_dir: HashMap<PathBuf, Arc<JsLintSetup>>,
    /// `None`: the config could not be used (logged), the fallback applies.
    by_source: HashMap<Source, Option<Arc<JsLintSetup>>>,
    fallback: Option<Arc<JsLintSetup>>,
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
    state: Mutex<State>,
    /// The config files given by [`Self::take_unwatched`].
    announced: Mutex<HashSet<PathBuf>>,
}

impl std::fmt::Debug for JsLint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsLint").field("explicit", &self.explicit).field("odoo_path", &self.odoo_path).finish_non_exhaustive()
    }
}

impl JsLint {
    /// `explicit`: the `js_lint_config` setting; `odoo_path`: where Odoo's profile is looked for.
    pub fn new(explicit: Option<PathBuf>, odoo_path: Option<PathBuf>) -> Self {
        Self { explicit, odoo_path, state: Mutex::default(), announced: Mutex::default() }
    }

    /// Whether a change of `path` changes the lint: one of the names of the configs, or a file read for one (the
    /// `js_lint_config` file, an `extends`).
    pub fn is_config(&self, path: &Path) -> bool {
        is_lint_config_file(path) || self.state.lock().unwrap().read.contains(path)
    }

    /// The config files read of another name than those the client is asked to watch, each given once.
    pub fn take_unwatched(&self) -> Vec<PathBuf> {
        let state = self.state.lock().unwrap();
        let mut announced = self.announced.lock().unwrap();
        state.read.iter().filter(|file| !is_lint_config_file(file) && announced.insert(file.to_path_buf())).cloned().collect()
    }

    /// Forget every config and linter (a lint config file changed).
    pub fn clear(&self) {
        *self.state.lock().unwrap() = State::default();
    }

    /// The linter for the JS file at `path`.
    pub fn setup_for(&self, path: &Path) -> Arc<JsLintSetup> {
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        let mut state = self.state.lock().unwrap();
        if let Some(setup) = state.by_dir.get(&dir) {
            return setup.clone();
        }
        let source = match &self.explicit {
            Some(file) => Some(Source::Explicit(file.clone())),
            None => discover(&dir, &mut state.logged),
        };
        let setup = match source {
            Some(source) => {
                let built = match state.by_source.get(&source) {
                    Some(built) => built.clone(),
                    None => {
                        let files = match &source {
                            Source::Explicit(file) | Source::Oxlintrc(file) => std::slice::from_ref(file),
                            Source::Eslintrc(chain) => chain,
                        };
                        state.read.extend(files.iter().map(|file| normalize(file.clone())));
                        let built = build_source(&source).map(Arc::new);
                        state.read.extend(built.iter().flat_map(|setup| setup.files.iter().cloned()));
                        state.by_source.insert(source, built.clone());
                        built
                    }
                };
                built.unwrap_or_else(|| self.fallback(&mut state))
            }
            None => self.fallback(&mut state),
        };
        state.by_dir.insert(dir, setup.clone());
        setup
    }

    /// Odoo's profile, else oxc's default set.
    fn fallback(&self, state: &mut State) -> Arc<JsLintSetup> {
        if let Some(setup) = &state.fallback {
            return setup.clone();
        }
        let profile = self.odoo_path.as_ref()
            .map(|odoo| odoo.join(ODOO_PROFILE))
            .filter(|file| file.is_file())
            .and_then(|file| build_odoo_profile(&file, self.odoo_path.as_deref().unwrap_or(Path::new(""))));
        let setup = Arc::new(profile.unwrap_or_else(oxc_default));
        info!("JS lint: files without a project config use {}", setup.source);
        state.fallback = Some(setup.clone());
        setup
    }
}

/// The nearest project config of `dir`: `.oxlintrc.json`, else the cascade of ESLint configs.
/// `None`: no config, or one that cannot be read before any readable one.
fn discover(dir: &Path, logged: &mut HashSet<PathBuf>) -> Option<Source> {
    let mut chain = vec![];
    let mut current = Some(dir);
    while let Some(d) = current {
        current = d.parent();
        if chain.is_empty() && d.join(OXLINTRC_FILE).is_file() {
            return Some(Source::Oxlintrc(d.join(OXLINTRC_FILE)));
        }
        if let Some(flat) = ESLINT_FLAT_FILES.iter().map(|name| d.join(name)).find(|file| file.is_file()) {
            log_unsupported(&flat, logged);
            break;
        }
        let Some(file) = ESLINTRC_FILES.iter().map(|name| d.join(name)).find(|file| file.is_file()) else { continue };
        let Some(config) = read_eslintrc(&file) else {
            log_unsupported(&file, logged);
            break;
        };
        chain.push(file);
        if config.get("root").and_then(Value::as_bool) == Some(true) {
            break;
        }
    }
    (!chain.is_empty()).then_some(Source::Eslintrc(chain))
}

fn log_unsupported(file: &Path, logged: &mut HashSet<PathBuf>) {
    if logged.insert(file.to_path_buf()) {
        warn!("JS lint: {} is not read (only .oxlintrc.json and JSON .eslintrc files are), use .oxlintrc.json", file.display());
    }
}

/// An ESLint config in JSON (with comments); `None` for a JS or YAML one, or an invalid one.
fn read_eslintrc(file: &Path) -> Option<Value> {
    let name = file.file_name()?.to_str()?;
    if !(name.ends_with(".json") || name == ".eslintrc") {
        return None;
    }
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str::<Value>(&plain_json(&text)).ok().filter(Value::is_object)
}

fn build_source(source: &Source) -> Option<JsLintSetup> {
    match source {
        Source::Explicit(file) => {
            let is_oxlint = file.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.contains("oxlintrc"));
            if is_oxlint { build_oxlintrc(file) } else { build_eslintrc(std::slice::from_ref(file)) }
        }
        Source::Oxlintrc(file) => build_oxlintrc(file),
        Source::Eslintrc(chain) => build_eslintrc(chain),
    }
}

/// oxc's default set: the correctness rules of its default plugins.
fn oxc_default() -> JsLintSetup {
    let mut store = ExternalPluginStore::default();
    let config = ConfigStoreBuilder::default().build(&mut store).expect("failed to build linter config");
    JsLintSetup {
        linter: Linter::new(LintOptions::default(), ConfigStore::new(config, Default::default(), store), None),
        ignores: vec![],
        files: vec![],
        source: "oxc's default rules".to_string(),
        inline_config: true,
        no_inline_config: vec![],
    }
}

/// A `.oxlintrc.json` as oxlint reads it: its rules on top of oxc's default set.
fn build_oxlintrc(file: &Path) -> Option<JsLintSetup> {
    let text = std::fs::read_to_string(file).map_err(|e| warn!("JS lint: cannot read {}: {e}", file.display())).ok()?;
    let Ok(mut json) = serde_json::from_str::<Value>(&plain_json(&text)) else {
        warn!("JS lint: {} is not valid JSON, not used", file.display());
        return None;
    };
    let mut skipped = vec![];
    let plugins = json.get("plugins").cloned();
    if let Some(rules) = json.get_mut("rules").and_then(Value::as_object_mut) {
        keep_runnable_rules(rules, plugins.as_ref(), &mut skipped);
    }
    for r#override in json.get_mut("overrides").and_then(Value::as_array_mut).into_iter().flatten() {
        let plugins = r#override.get("plugins").cloned().or_else(|| plugins.clone());
        if let Some(rules) = r#override.get_mut("rules").and_then(Value::as_object_mut) {
            keep_runnable_rules(rules, plugins.as_ref(), &mut skipped);
        }
    }
    let ignore_patterns = string_list(json.get("ignorePatterns"));
    let dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
    let setup = build_setup(&json, file, false, vec![(ignore_patterns, dir)], format!("{}", file.display()));
    log_built(file, &skipped, setup.is_some());
    setup
}

/// A cascade of ESLint configs (nearest first) translated to oxc.
fn build_eslintrc(chain: &[PathBuf]) -> Option<JsLintSetup> {
    let mut translation = Translation::default();
    let root_dir = chain.last()?.parent().unwrap_or(Path::new("")).to_path_buf();
    for file in chain.iter().rev() {
        let Some(config) = read_eslintrc(file) else {
            warn!("JS lint: {} is not a JSON ESLint config, not used", file.display());
            return None;
        };
        translation.apply(&config, file, file.parent().unwrap_or(Path::new("")), &root_dir, 0);
    }
    let ignores = std::mem::take(&mut translation.ignores);
    let files = std::mem::take(&mut translation.files);
    let inline_config = !translation.no_inline_config;
    let no_inline_config: Vec<LintIgnoreMatcher> = std::mem::take(&mut translation.no_inline_files).iter()
        .map(|(patterns, root)| LintIgnoreMatcher::new(patterns, root, vec![])).collect();
    let (json, skipped) = translation.into_oxlintrc();
    let source = chain.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(" + ");
    let setup = build_setup(&json, chain.last().unwrap(), true, ignores, source).map(|setup| JsLintSetup { files, inline_config, no_inline_config, ..setup });
    log_built(&chain[0], &skipped, setup.is_some());
    setup
}

/// Odoo's `_eslintrc.json`, translated, limited to the rules of oxc's default set, at warning severity, ignoring
/// [`ODOO_PROFILE_IGNORES`] under `odoo_path`.
fn build_odoo_profile(file: &Path, odoo_path: &Path) -> Option<JsLintSetup> {
    let config = read_eslintrc(file)?;
    let mut translation = Translation::default();
    let dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
    translation.apply(&config, file, &dir, &dir, 0);
    let (mut json, mut skipped) = translation.into_oxlintrc();
    let default_rules = default_rule_ids();
    let plugins = json.get("plugins").cloned();
    if let Some(rules) = json.get_mut("rules").and_then(Value::as_object_mut) {
        rules.retain(|name, value| {
            let enabled = severity(value).is_some_and(|s| s != "off");
            let keep = enabled && rule_identity(name, value, plugins.as_ref()).ok().flatten()
                .is_some_and(|id| default_rules.contains(&id));
            if keep {
                set_severity(value, "warn");
            } else if enabled {
                skipped.push(format!("{name} (not in oxc's default set)"));
            }
            keep
        });
    }
    let ignores = vec![(ODOO_PROFILE_IGNORES.iter().map(|p| p.to_string()).collect(), odoo_path.to_path_buf())];
    let setup = build_setup(&json, file, true, ignores, format!("Odoo's profile {}", file.display()));
    log_built(file, &skipped, setup.is_some());
    setup
}

fn log_built(file: &Path, skipped: &[String], ok: bool) {
    if !ok {
        return;
    }
    if skipped.is_empty() {
        info!("JS lint: using {}", file.display());
    } else {
        info!("JS lint: using {}; rules not run: {}", file.display(), skipped.join(", "));
    }
}

fn build_setup(json: &Value, path: &Path, start_empty: bool, ignores: Vec<(Vec<String>, PathBuf)>, source: String) -> Option<JsLintSetup> {
    let mut json = json.clone();
    drop_unreadable_overrides(&mut json, path);
    let mut oxlintrc = Oxlintrc::from_json_value(&json)
        .map_err(|e| warn!("JS lint: {} is not a valid config, not used: {e}", path.display())).ok()?;
    oxlintrc.path = path.to_path_buf();
    let mut store = ExternalPluginStore::default();
    let config = ConfigStoreBuilder::from_oxlintrc(start_empty, oxlintrc, None, &mut store, None)
        .and_then(|builder| builder.build(&mut store))
        .map_err(|e| warn!("JS lint: {} cannot be used: {e}", path.display())).ok()?;
    let ignores = ignores.into_iter()
        .filter(|(patterns, _)| !patterns.is_empty())
        .map(|(patterns, root)| LintIgnoreMatcher::new(&patterns, &root, vec![]))
        .collect();
    Some(JsLintSetup {
        linter: Linter::new(LintOptions::default(), ConfigStore::new(config, Default::default(), store), None),
        ignores,
        files: vec![],
        source,
        // those that start from no rule are translated from ESLint
        inline_config: start_empty,
        no_inline_config: vec![],
    })
}

/// Drop the patterns of the overrides oxc cannot read (`[bad`), the overrides left without files or that cannot be
/// read for another reason: not the whole config.
fn drop_unreadable_overrides(json: &mut Value, path: &Path) {
    let Some(overrides) = json.get_mut("overrides").and_then(Value::as_array_mut) else { return };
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
                        warn!("JS lint: {}: the pattern {pattern} of an override cannot be read, not used", path.display());
                    }
                    keep
                });
            }
        }
        let keep = r#override.get("files").and_then(Value::as_array).is_some_and(|files| !files.is_empty()) && readable(r#override);
        if !keep {
            warn!("JS lint: {}: an override cannot be read, not used", path.display());
        }
        keep
    });
}

/// The (plugin, rule) of every rule in oxc's default set.
fn default_rule_ids() -> HashSet<(&'static str, &'static str)> {
    let mut store = ExternalPluginStore::default();
    ConfigStoreBuilder::default().build(&mut store)
        .map(|config| config.rules().iter().map(|(rule, _)| (rule.plugin_name(), rule.name())).collect())
        .unwrap_or_default()
}

/// The (plugin, rule) oxc runs for `name` with the options of `value`; `Ok(None)`: a rule of a plugin that is
/// not enabled; `Err`: a rule oxc does not have, or options it rejects.
fn rule_identity(name: &str, value: &Value, plugins: Option<&Value>) -> Result<Option<(&'static str, &'static str)>, String> {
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
    Ok(config.rules().first().map(|(rule, _)| (rule.plugin_name(), rule.name())))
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

/// An ESLint config cascade being translated to an oxlint config.
#[derive(Default)]
struct Translation {
    rules: Map<String, Value>,
    env: Map<String, Value>,
    globals: Map<String, Value>,
    plugins: Vec<String>,
    overrides: Vec<Value>,
    /// The `ignorePatterns` of each config, with the directory they are relative to.
    ignores: Vec<(Vec<String>, PathBuf)>,
    /// The files extended.
    files: Vec<PathBuf>,
    no_inline_config: bool,
    /// The files of the overrides with `noInlineConfig`, with the directory they are relative to.
    no_inline_files: Vec<(Vec<String>, PathBuf)>,
    skipped: Vec<String>,
}

/// The files of an override that holds for all.
const ALL_FILES: &str = "**/*";

impl Translation {
    /// Apply one ESLint config, after the ones it extends. `base_dir`: the directory its patterns are relative to, that of
    /// the config of the cascade that extends it. `root_dir`: the directory the oxlint config is relative to (the
    /// farthest config of the cascade).
    fn apply(&mut self, config: &Value, file: &Path, base_dir: &Path, root_dir: &Path, depth: usize) {
        let dir = file.parent().unwrap_or(Path::new(""));
        let ignored = string_list(config.get("ignorePatterns"));
        if !ignored.is_empty() {
            self.ignores.push((ignored, base_dir.to_path_buf()));
        }
        for extend in string_list(config.get("extends")) {
            match extend.as_str() {
                "eslint:recommended" => {
                    let error = json!("error");
                    self.add_rules(ESLINT8_RECOMMENDED.iter().map(|rule| (*rule, &error)));
                }
                "prettier" | "plugin:prettier/recommended" => {
                    let off = json!("off");
                    self.add_rules(PRETTIER_OFF.iter().map(|rule| (*rule, &off)));
                }
                path if (path.starts_with("./") || path.starts_with("../") || Path::new(path).is_absolute()) && depth < 8 => {
                    let extended = normalize(dir.join(path));
                    self.files.push(extended.clone());
                    match read_eslintrc(&extended) {
                        Some(extended_config) => self.apply(&extended_config, &extended, base_dir, root_dir, depth + 1),
                        None => self.skipped.push(format!("extends {path} (not a JSON ESLint config)")),
                    }
                }
                other => self.skipped.push(format!("extends {other}")),
            }
        }
        for plugin in string_list(config.get("plugins")) {
            if LintPlugins::try_from(plugin.as_str()).is_ok() && !self.plugins.contains(&plugin) {
                self.plugins.push(plugin);
            }
        }
        if let Some(no_inline_config) = config.get("noInlineConfig").and_then(Value::as_bool) {
            self.no_inline_config = no_inline_config;
        }
        merge_object(&mut self.env, config.get("env"), |v| v.is_boolean());
        merge_object(&mut self.globals, config.get("globals"), valid_global);
        if let Some(rules) = config.get("rules").and_then(Value::as_object) {
            self.add_rules(rules.iter().map(|(name, value)| (name.as_str(), value)));
        }
        let prefix = base_dir.strip_prefix(root_dir).ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        for r#override in config.get("overrides").and_then(Value::as_array).into_iter().flatten() {
            let files: Vec<String> = string_list(r#override.get("files")).iter().map(|p| rebase_pattern(p, &prefix)).collect();
            if files.is_empty() {
                continue;
            }
            if r#override.get("noInlineConfig").and_then(Value::as_bool) == Some(true) {
                let patterns = string_list(r#override.get("files")).iter().map(|p| rebase_pattern(p, ""))
                    .chain(string_list(r#override.get("excludedFiles")).iter().map(|p| format!("!{}", rebase_pattern(p, "")))).collect();
                self.no_inline_files.push((patterns, base_dir.to_path_buf()));
            }
            let mut translated = Map::new();
            translated.insert("files".into(), json!(files));
            let excluded: Vec<String> = string_list(r#override.get("excludedFiles")).iter().map(|p| rebase_pattern(p, &prefix)).collect();
            if !excluded.is_empty() {
                translated.insert("excludeFiles".into(), json!(excluded));
            }
            let mut rules = Map::new();
            for (name, value) in r#override.get("rules").and_then(Value::as_object).into_iter().flatten() {
                self.merge_override_rule(&mut rules, &files, name, value);
            }
            translated.insert("rules".into(), Value::Object(rules));
            let mut env = Map::new();
            merge_object(&mut env, r#override.get("env"), |v| v.is_boolean());
            if !env.is_empty() {
                translated.insert("env".into(), Value::Object(env));
            }
            let mut globals = Map::new();
            merge_object(&mut globals, r#override.get("globals"), valid_global);
            if !globals.is_empty() {
                translated.insert("globals".into(), Value::Object(globals));
            }
            if r#override.get("extends").is_some() {
                self.skipped.push(format!("extends of the overrides {files:?}"));
            }
            self.overrides.push(Value::Object(translated));
        }
    }

    /// The rules of a config for all its files. After an override of an earlier config they are an override too: the
    /// later config wins.
    fn add_rules<'r>(&mut self, rules: impl Iterator<Item = (&'r str, &'r Value)>) {
        if self.overrides.is_empty() {
            for (name, value) in rules {
                merge_rule(&mut self.rules, name, value);
            }
            return;
        }
        let files = [ALL_FILES.to_string()];
        let mut later = Map::new();
        let mut bare: HashSet<String> = HashSet::default();
        for (name, value) in rules {
            if value.as_array().is_none_or(|value| value.len() < 2) {
                bare.insert(name.to_string());
            } else {
                bare.remove(name);
            }
            self.merge_override_rule(&mut later, &files, name, value);
        }
        if later.is_empty() {
            return;
        }
        // the files of an earlier override keep the options it gives to a rule that only gets another severity
        let mut kept = vec![];
        for earlier in self.overrides.iter().filter(|earlier| string_list(earlier.get("files")) != files) {
            let mut rules = Map::new();
            for (name, value) in earlier.get("rules").and_then(Value::as_object).into_iter().flatten() {
                if bare.contains(name) && value.as_array().is_some_and(|value| value.len() > 1) {
                    let mut value = value.clone();
                    set_severity(&mut value, later.get(name).and_then(severity).unwrap_or("off"));
                    rules.insert(name.clone(), value);
                }
            }
            if !rules.is_empty() {
                let mut again = Map::new();
                for key in ["files", "excludeFiles"] {
                    if let Some(patterns) = earlier.get(key) {
                        again.insert(key.into(), patterns.clone());
                    }
                }
                again.insert("rules".into(), Value::Object(rules));
                kept.push(Value::Object(again));
            }
        }
        self.overrides.push(json!({ "files": files, "rules": later }));
        self.overrides.extend(kept);
    }

    /// A rule of an override for `files`: a bare severity keeps the options the rule has before, for all files or in an
    /// override of the same files.
    fn merge_override_rule(&self, rules: &mut Map<String, Value>, files: &[String], name: &str, value: &Value) {
        if !rules.contains_key(name)
            && let Some(before) = self.overrides.iter().rev()
                .filter(|earlier| {
                    let earlier = string_list(earlier.get("files"));
                    earlier == files || earlier == [ALL_FILES]
                })
                .find_map(|earlier| earlier.get("rules").and_then(|rules| rules.get(name)))
                .or_else(|| self.rules.get(name)) {
                    rules.insert(name.to_string(), before.clone());
                }
        merge_rule(rules, name, value);
    }

    /// The oxlint config: ESLint's rule semantics made explicit, the rules oxc cannot run dropped; and what was
    /// not translated.
    fn into_oxlintrc(mut self) -> (Value, Vec<String>) {
        let mut skipped = std::mem::take(&mut self.skipped);
        let mut plugins: Vec<Value> = ["unicorn", "typescript", "oxc"].iter().map(|p| json!(p)).collect();
        plugins.extend(self.plugins.iter().map(|p| json!(p)));
        let plugins = Value::Array(plugins);
        let mut overrides = std::mem::take(&mut self.overrides);
        for rules in std::iter::once(&mut self.rules)
            .chain(overrides.iter_mut().filter_map(|o| o.get_mut("rules").and_then(Value::as_object_mut)))
        {
            for (rule, reason) in SKIPPED_ESLINT_RULES {
                if rules.remove(*rule).is_some_and(|v| severity(&v).is_some_and(|s| s != "off")) {
                    skipped.push(format!("{rule} ({reason})"));
                }
            }
            for value in rules.values_mut() {
                normalize_severity(value);
            }
            if let Some(value) = rules.get_mut("no-unused-vars") {
                eslint8_no_unused_vars(value);
            }
            keep_runnable_rules(rules, Some(&plugins), &mut skipped);
        }
        let json = json!({
            "plugins": plugins,
            "env": Value::Object(self.env),
            "globals": Value::Object(self.globals),
            "rules": Value::Object(self.rules),
            "overrides": overrides,
        });
        (json, skipped)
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

/// A pattern of ESLint `overrides`, relative to the directory `prefix` below the oxlint config: a pattern
/// without a slash matches the file name in any directory.
fn rebase_pattern(pattern: &str, prefix: &str) -> String {
    let pattern = pattern.trim_start_matches("./");
    let pattern = if pattern.contains('/') { pattern.to_string() } else { format!("**/{pattern}") };
    if prefix.is_empty() { pattern } else { format!("{prefix}/{pattern}") }
}

/// ESLint merges the rule of a later config over the earlier one: a bare severity keeps the earlier options.
fn merge_rule(rules: &mut Map<String, Value>, name: &str, value: &Value) {
    let merged = match (rules.get(name), value) {
        (Some(Value::Array(old)), Value::String(_) | Value::Number(_)) if old.len() > 1 => {
            let mut merged = old.clone();
            merged[0] = value.clone();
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
    value.is_boolean() || value.as_str().is_some_and(|s| matches!(s, "readonly" | "readable" | "writable" | "writeable" | "off"))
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
        Value::String(s) => match s.as_str() {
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
    let unquoted = |text: &str| text.trim().trim_matches(['"', '\'']).to_string();
    let mut off = HashSet::default();
    for comment in block_comments {
        let Some(config) = comment.trim_start().strip_prefix("eslint").filter(|config| config.starts_with(char::is_whitespace)) else { continue };
        // `-- why`
        let config = DESCRIPTION.find(config).map_or(config, |end| &config[..end.start()]).trim();
        let config = config.strip_prefix('{').and_then(|inner| inner.strip_suffix('}')).unwrap_or(config);
        let Some(entries) = split_entries(config) else { continue };
        let entries: Vec<&str> = entries.into_iter().filter(|entry| !entry.trim().is_empty()).collect();
        let settings: Vec<Option<(String, bool)>> = entries.iter().map(|entry| {
            let (rule, setting) = entry.split_once(':')?;
            let setting = setting.trim().trim_start_matches('[').split([',', ']']).next().unwrap_or("");
            Some((unquoted(rule), matches!(unquoted(setting).to_lowercase().as_str(), "off" | "0")))
        }).collect();
        if settings.iter().any(Option::is_none) {
            continue;
        }
        for (rule, is_off) in settings.into_iter().flatten() {
            if is_off {
                off.insert(rule);
            } else {
                off.remove(&rule);
            }
        }
    }
    off
}

/// `a: 0, b: [1, {c: 2}]` at the commas that separate the rules; `None` when a bracket or a quote is not closed.
fn split_entries(config: &str) -> Option<Vec<&str>> {
    let (mut entries, mut start, mut depth, mut quote) = (vec![], 0, 0usize, None);
    for (index, c) in config.char_indices() {
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (Some(_), _) => {},
            (None, '"' | '\'') => quote = Some(c),
            (None, '[' | '{') => depth += 1,
            (None, ']' | '}') => depth = depth.checked_sub(1)?,
            (None, ',') if depth == 0 => {
                entries.push(&config[start..index]);
                start = index + 1;
            },
            _ => {},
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
        assert_eq!(off(&[" eslint no-console: \"off\", no-debugger: 0 "]), ["no-console", "no-debugger"]);
        assert_eq!(off(&["eslint 'no-empty': ['off', {a: [1, 2]}], no-undef: [2, {b: 0}], \"curly\": 0 -- no-var: 0"]), ["curly", "no-empty"]);
        assert_eq!(off(&[" eslint\n no-console: off,\n"]), ["no-console"]);
        assert_eq!(off(&[" eslint no-console: off", " eslint no-console: error "]), [""; 0]);
        assert_eq!(off(&[" eslint no-debugger: OFF\n-- why, no-console: off"]), ["no-debugger"]);
        assert_eq!(off(&[" eslint no-debugger: off --- why ", " eslint {\"no-var\": \"off\"} "]), ["no-debugger", "no-var"]);
        assert_eq!(off(&[" eslint no-debugger: off, garbage", " eslint a: off ] , b: off", " eslint c: \"off'"]), [""; 0]);
        assert_eq!(off(&[" eslint-disable no-console: off", " eslintish no-console: off", " global a: off "]), [""; 0]);
    }

    #[test]
    fn test_merge_rule_keeps_options() {
        let mut rules = Map::new();
        merge_rule(&mut rules, "no-unused-vars", &json!(["error", {"args": "none"}]));
        merge_rule(&mut rules, "no-unused-vars", &json!("warn"));
        assert_eq!(rules["no-unused-vars"], json!(["warn", {"args": "none"}]));
    }

    #[test]
    fn test_rebase_pattern() {
        assert_eq!(rebase_pattern("*.test.js", ""), "**/*.test.js");
        assert_eq!(rebase_pattern("./static/tests/**", "sub"), "sub/static/tests/**");
    }
}
