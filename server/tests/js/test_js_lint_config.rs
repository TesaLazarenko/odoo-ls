//! The JS lint follows the project's config (`.oxlintrc.json`, `.eslintrc.json`, `js_lint_config`), and
//! without one Odoo's profile (`addons/web/tooling/_eslintrc.json`), see `core::js_lint`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use oxc::diagnostics::Severity;
use odoo_ls_server::core::file_mgr::parse_js;
use odoo_ls_server::core::js_lint::JsLint;
use odoo_ls_server::utils::PathSanitizer;

/// `fixtures/07-js/addons/js_lint_cfg/static/src/unused_params.js` of the 1.9.0 research.
const UNUSED_PARAMS: &str = "/** @odoo-module **/
// Odoo's _eslintrc.json: \"no-unused-vars\": [\"error\", {\"args\": \"none\", \"caughtErrors\": \"all\"}]
export function onChange(record, changes) {
    return record.id;
}
export class Renderer {
    render(props, env) {
        return 1;
    }
}
export function unusedVariable() {
    const notRead = 1;
    try {
        return 2;
    } catch (error) {
        return 3;
    }
}
";

/// Rules oxc runs by default that Odoo's profile does not enable, and one both run (`no-debugger`, line 13).
const NOT_IN_ODOO_CONFIG: &str = "/** @odoo-module **/
// rules oxc runs by default that Odoo's configuration does not enable
export function shortCircuit(cb) {
    cb && cb();
}
export function sized(n) {
    return new Array(n);
}
export function spreadFallback(options) {
    return { ...(options || {}) };
}
export function stop() {
    debugger;
}
";

/// (line, rule) of each lint diagnostic of `source` parsed as the file `path`.
fn lint(js_lint: &JsLint, path: &Path, source: &str) -> Vec<(usize, String)> {
    lint_with_severity(js_lint, path, source).into_iter().map(|(line, rule, _)| (line, rule)).collect()
}

fn lint_with_severity(js_lint: &JsLint, path: &Path, source: &str) -> Vec<(usize, String, Severity)> {
    let parsed = parse_js(source, &path.sanitize(), js_lint);
    assert!(parsed.syntax_diagnostics.is_empty(), "{:?}", parsed.syntax_diagnostics);
    let mut found: Vec<_> = parsed.lint_diagnostics.iter()
        .filter_map(|d| {
            let offset = d.labels.first()?.offset() as usize;
            let line = source[..offset].matches('\n').count() + 1;
            Some((line, d.code.number.as_deref().unwrap_or_default().to_string(), d.severity))
        })
        .collect();
    found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    found
}

fn rules(found: &[(usize, String)]) -> Vec<&str> {
    found.iter().map(|(_, rule)| rule.as_str()).collect()
}

/// Writes `source` at `relative` under `root`, gives back its path.
fn write(root: &TempDir, relative: &str, source: &str) -> PathBuf {
    let file = root.child(relative);
    file.write_str(source).unwrap();
    file.path().to_path_buf()
}

fn odoo_path() -> PathBuf {
    PathBuf::from(std::env::var("COMMUNITY_PATH").expect("COMMUNITY_PATH must point at an Odoo checkout"))
}

/// Without a project config, Odoo's profile applies: an unused parameter is not reported (`args: none`), an unused
/// variable and an unused caught error still are (lines 12 and 15, as ESLint with Odoo's config); the unicorn rules
/// and `no-unused-expressions`, which Odoo does not enable, are not run, `no-debugger` is. Severity stays warning.
#[test]
fn test_js_lint_odoo_profile_without_project_config() {
    let root = TempDir::new().unwrap();
    let js_lint = JsLint::new(None, Some(odoo_path()));
    let unused = write(&root, "mod/static/src/unused_params.js", UNUSED_PARAMS);
    assert_eq!(
        lint_with_severity(&js_lint, &unused, UNUSED_PARAMS),
        [(12, "no-unused-vars".to_string(), Severity::Warning), (15, "no-unused-vars".to_string(), Severity::Warning)],
    );
    let other = write(&root, "mod/static/src/not_in_odoo_config.js", NOT_IN_ODOO_CONFIG);
    assert_eq!(lint(&js_lint, &other, NOT_IN_ODOO_CONFIG), [(13, "no-debugger".to_string())]);
    assert!(js_lint.setup_for(&other).source.starts_with("Odoo's profile"), "{}", js_lint.setup_for(&other).source);

    // Without Odoo's profile either: oxc's default set, as before.
    let bare = JsLint::new(None, None);
    let found = lint(&bare, &unused, UNUSED_PARAMS);
    assert!(found.contains(&(3, "no-unused-vars".to_string())), "{found:?}");
    assert!(rules(&lint(&bare, &other, NOT_IN_ODOO_CONFIG)).contains(&"no-new-array"));
}

/// A project `.eslintrc.json` is translated: a rule it turns off is silent, `eslint:recommended` (ESLint 8) is run, rules
/// it does not enable are not, and its severities are kept. Configs cascade like in ESLint 8: the module's config
/// (without `root`) turns `no-unused-vars` off on top of the repository's one, which has `root: true`; the config above it
/// is not read. A config is built once for all the directories under it.
#[test]
fn test_js_lint_project_eslintrc() {
    let root = TempDir::new().unwrap();
    // Above the root config: must not be read.
    root.child(".eslintrc.json").write_str(r#"{"rules": {"no-debugger": "off"}}"#).unwrap();
    root.child("repo/.eslintrc.json").write_str(r#"{
        // comments are allowed
        "root": true,
        "extends": ["eslint:recommended", "plugin:prettier/recommended"],
        "parserOptions": {"ecmaVersion": 2022, "sourceType": "module"},
        "env": {"browser": true, "es2022": true},
        "globals": {"odoo": "readonly"},
        "rules": {"prettier/prettier": "error", "no-unused-vars": ["error", {"args": "all"}], "no-debugger": "warn"},
        "ignorePatterns": ["other/static/ignored/**"]
    }"#).unwrap();
    root.child("repo/mod/.eslintrc.json").write_str(r#"{"rules": {"no-unused-vars": "off"}}"#).unwrap();
    let js_lint = JsLint::new(None, Some(odoo_path()));

    // In the module: no-unused-vars off, the rest of the repository's config on.
    let silenced = write(&root, "repo/mod/static/src/unused_params.js", UNUSED_PARAMS);
    assert_eq!(lint(&js_lint, &silenced, UNUSED_PARAMS), []);
    let other = write(&root, "repo/mod/static/src/not_in_odoo_config.js", NOT_IN_ODOO_CONFIG);
    assert_eq!(lint_with_severity(&js_lint, &other, NOT_IN_ODOO_CONFIG), [(13, "no-debugger".to_string(), Severity::Warning)]);

    // Elsewhere in the repository: its options (`args: all`, and ESLint 8's `caughtErrors: none`), at error severity.
    let unused = write(&root, "repo/other/static/src/unused_params.js", UNUSED_PARAMS);
    let found = lint_with_severity(&js_lint, &unused, UNUSED_PARAMS);
    let lines: Vec<usize> = found.iter().map(|(line, _, _)| *line).collect();
    assert_eq!(lines, [3, 7, 7, 12], "{found:?}");
    assert!(found.iter().all(|(_, rule, severity)| rule == "no-unused-vars" && *severity == Severity::Error), "{found:?}");

    // ignorePatterns
    let ignored = write(&root, "repo/other/static/ignored/unused_params.js", UNUSED_PARAMS);
    assert_eq!(lint(&js_lint, &ignored, UNUSED_PARAMS), []);

    // One linter per config, whatever the directory.
    let deeper = write(&root, "repo/mod/static/src/sub/x.js", "export const x = 1;\n");
    assert!(Arc::ptr_eq(&js_lint.setup_for(&silenced), &js_lint.setup_for(&deeper)));
    assert!(!Arc::ptr_eq(&js_lint.setup_for(&silenced), &js_lint.setup_for(&unused)));
}

/// A project `.oxlintrc.json` is read natively: its rules on top of oxc's default set, as oxlint does. It is preferred to an
/// `.eslintrc.json` of the same directory.
#[test]
fn test_js_lint_project_oxlintrc() {
    let root = TempDir::new().unwrap();
    root.child("repo/.oxlintrc.json").write_str(r#"{
        "rules": {"no-unused-vars": "off", "unicorn/no-new-array": "off", "no-unknown-rule-of-a-newer-oxc": "error"}
    }"#).unwrap();
    root.child("repo/.eslintrc.json").write_str(r#"{"root": true, "rules": {"no-debugger": "off"}}"#).unwrap();
    let js_lint = JsLint::new(None, Some(odoo_path()));

    let unused = write(&root, "repo/mod/static/src/unused_params.js", UNUSED_PARAMS);
    assert_eq!(lint(&js_lint, &unused, UNUSED_PARAMS), []);
    let other = write(&root, "repo/mod/static/src/not_in_odoo_config.js", NOT_IN_ODOO_CONFIG);
    let found = lint(&js_lint, &other, NOT_IN_ODOO_CONFIG);
    assert!(!rules(&found).contains(&"no-new-array"), "{found:?}");
    assert!(rules(&found).contains(&"no-unused-expressions"), "oxc's default set stays on: {found:?}");
    assert!(rules(&found).contains(&"no-debugger"), "the .eslintrc.json is not read: {found:?}");
}

/// `js_lint_config` in odools.toml names the config of every file, before the project's own.
/// `/* eslint rule: off */` turns a rule off in its file, with an ESLint config that lets it; oxlint does not read it.
#[test]
fn test_js_lint_inline_config() {
    let root = TempDir::new().unwrap();
    let js_lint = JsLint::new(None, None);
    let source = "/* eslint no-console: \"off\", no-debugger: 0 -- why */\nconsole.log(1);\ndebugger;\n";
    let line = "// eslint no-console: off\nconsole.log(1);\n";
    let console = "{\"rules\": {\"no-console\": \"error\", \"no-debugger\": \"error\"}, \"root\": true}";
    write(&root, "eslint/.eslintrc.json", console);
    let file = write(&root, "eslint/a.js", source);
    assert_eq!(lint(&js_lint, &file, source), []);
    assert_eq!(rules(&lint(&js_lint, &file, line)), ["no-console"]);
    write(&root, "strict/.eslintrc.json", &console.replace("\"root\"", "\"noInlineConfig\": true, \"root\""));
    let file = write(&root, "strict/a.js", source);
    assert_eq!(rules(&lint(&js_lint, &file, source)), ["no-console", "no-debugger"]);
    write(&root, "ox/.oxlintrc.json", "{\"rules\": {\"no-console\": \"error\"}}");
    let file = write(&root, "ox/a.js", source);
    assert_eq!(rules(&lint(&js_lint, &file, source)), ["no-console", "no-debugger"]);
}

/// A bare severity keeps the options an override of an extended config gives for its files; `noInlineConfig` of an
/// override is of its files.
#[test]
fn test_js_lint_options_of_extended_override() {
    let root = TempDir::new().unwrap();
    let js_lint = JsLint::new(None, None);
    write(&root, "base.json", "{\"overrides\": [{\"files\": [\"a.js\"], \"rules\": {\"no-console\": [\"error\", {\"allow\": [\"log\"]}]}}]}");
    write(&root, ".eslintrc.json", "{\"root\": true, \"extends\": [\"./base.json\"], \"rules\": {\"no-console\": \"error\"}, \"overrides\": [{\"files\": [\"strict.js\"], \"noInlineConfig\": true}]}");
    let source = "console.log(1);\n";
    let file = write(&root, "a.js", source);
    assert_eq!(lint(&js_lint, &file, source), []);
    let file = write(&root, "b.js", source);
    assert_eq!(rules(&lint(&js_lint, &file, source)), ["no-console"]);
    let source = "/* eslint no-console: off */\nconsole.log(1);\n";
    let file = write(&root, "c.js", source);
    assert_eq!(lint(&js_lint, &file, source), []);
    let file = write(&root, "strict.js", source);
    assert_eq!(rules(&lint(&js_lint, &file, source)), ["no-console"]);
}

/// A byte order mark, trailing commas and a pattern that cannot be read do not discard a config.
#[test]
fn test_js_lint_lenient_config() {
    let source = "console.log(1);\ndebugger;\n";
    for (name, config) in [
        ("comma/.oxlintrc.json", "{\"rules\": {\"no-console\": \"error\",},}"),
        ("bom/.eslintrc.json", "\u{feff}{\"root\": true, \"rules\": {\"no-console\": \"error\"}}"),
        ("glob/.oxlintrc.json", "{\"rules\": {\"no-console\": \"error\"}, \"overrides\": [{\"files\": [\"[bad\", \"{a,b\"], \"rules\": {}}]}"),
        ("some/.eslintrc.json", "{\"root\": true, \"overrides\": [{\"files\": [\"[bad\", \"*.js\"], \"excludedFiles\": \"{a,b\", \"rules\": {\"no-console\": \"error\"}}]}"),
    ] {
        let root = TempDir::new().unwrap();
        write(&root, name, config);
        let file = write(&root, &format!("{}/a.js", name.split('/').next().unwrap()), source);
        let found = lint(&JsLint::new(None, None), &file, source);
        assert!(rules(&found).contains(&"no-console"), "{name}: {found:?}");
    }
}

#[test]
fn test_js_lint_explicit_config() {
    let root = TempDir::new().unwrap();
    root.child("repo/.eslintrc.json").write_str(r#"{"root": true, "rules": {"no-debugger": "error"}}"#).unwrap();
    let explicit = root.child("lint/my_eslintrc.json");
    explicit.write_str(r#"{"rules": {"no-unused-vars": ["warn", {"args": "none"}]}}"#).unwrap();
    let js_lint = JsLint::new(Some(explicit.path().to_path_buf()), Some(odoo_path()));

    let other = write(&root, "repo/mod/static/src/not_in_odoo_config.js", NOT_IN_ODOO_CONFIG);
    assert_eq!(lint(&js_lint, &other, NOT_IN_ODOO_CONFIG), []);
    let unused = write(&root, "repo/mod/static/src/unused_params.js", UNUSED_PARAMS);
    assert_eq!(lint(&js_lint, &unused, UNUSED_PARAMS), [(12, "no-unused-vars".to_string())]);
}

/// The patterns of a config reached by `extends` are relative to the config that extends it, as in ESLint.
#[test]
fn test_js_lint_patterns_of_extended_config() {
    let root = TempDir::new().unwrap();
    root.child("repo/.eslintrc.json").write_str(r#"{"root": true, "extends": "./config/base.json"}"#).unwrap();
    root.child("repo/config/base.json").write_str(r#"{
        "rules": {"no-debugger": "error"},
        "overrides": [{"files": ["static/src/a.js"], "rules": {"no-debugger": "off"}}],
        "ignorePatterns": ["static/src/ign*.js"]
    }"#).unwrap();
    let js_lint = JsLint::new(None, None);
    let source = "debugger;\n";
    for (name, expected) in [("a.js", 0), ("ign.js", 0), ("control.js", 1)] {
        let file = write(&root, &format!("repo/static/src/{name}"), source);
        assert_eq!(lint(&js_lint, &file, source).len(), expected, "{name}");
    }
    // a change of the extended config changes the lint; the client is asked to watch it, once
    let base = root.child("repo/config/base.json").path().to_path_buf();
    assert!(js_lint.is_config(&base) && !js_lint.is_config(root.child("repo/config/other.json").path()));
    assert_eq!(js_lint.take_unwatched(), std::slice::from_ref(&base));
    assert!(js_lint.take_unwatched().is_empty());
    root.child("repo/config/base.json").write_str(r#"{"rules": {"no-debugger": "off"}}"#).unwrap();
    js_lint.clear();
    let control = root.child("repo/static/src/control.js").path().to_path_buf();
    assert_eq!(lint(&js_lint, &control, source), []);
    let explicit = root.child("mylint.json");
    explicit.write_str(r#"{"rules": {}}"#).unwrap();
    let js_lint = JsLint::new(Some(explicit.path().to_path_buf()), None);
    js_lint.setup_for(&control);
    assert!(js_lint.is_config(explicit.path()));
}

/// The rules of a config win over the overrides of those before it (its parent directory, what it extends), its own
/// overrides over its rules; a severity alone keeps the options of the rule.
#[test]
fn test_js_lint_order_of_overrides() {
    let root = TempDir::new().unwrap();
    root.child("repo/.eslintrc.json").write_str(r#"{
        "root": true,
        "rules": {"no-unused-vars": ["error", {"args": "none"}]},
        "overrides": [{"files": ["**/*.js"], "rules": {"no-debugger": "error", "no-unused-vars": "warn"}}]
    }"#).unwrap();
    root.child("repo/static/src/sub/.eslintrc.json").write_str(r#"{
        "rules": {"no-debugger": "off"},
        "overrides": [{"files": ["again.js"], "rules": {"no-debugger": "warn"}}]
    }"#).unwrap();
    let js_lint = JsLint::new(None, None);
    let source = "export function f(unusedArg) { debugger; const unused = 1; return 1; }\n";
    let found = |name: &str| {
        let file = write(&root, name, source);
        lint_with_severity(&js_lint, &file, source).into_iter().map(|(_, rule, severity)| (rule, severity)).collect::<Vec<_>>()
    };
    let unused = ("no-unused-vars".to_string(), Severity::Warning);
    assert_eq!(found("repo/static/src/a.js"), [("no-debugger".to_string(), Severity::Error), unused.clone()]);
    assert_eq!(found("repo/static/src/sub/b.js"), std::slice::from_ref(&unused));
    assert_eq!(found("repo/static/src/sub/again.js"), [("no-debugger".to_string(), Severity::Warning), unused]);
}

/// Vendored and generated files are not linted: a `lib/` directory anywhere under `static/` (`static/src/lib/`, a test
/// helper's `test/lib/`, as `markerclusterer.js` and `mocha.js` in Odoo), and, under Odoo's profile, the generated
/// `o_spreadsheet.js` that Odoo's `_eslintignore` excludes. The files next to them still are.
#[test]
fn test_js_lint_skips_vendored_and_generated_files() {
    let root = TempDir::new().unwrap();
    let js_lint = JsLint::new(None, Some(odoo_path()));
    for vendored in ["mod/static/src/lib/markerclusterer.js", "mod/static/src/js/editor/test/lib/mocha.js"] {
        let file = write(&root, vendored, NOT_IN_ODOO_CONFIG);
        assert_eq!(lint(&js_lint, &file, NOT_IN_ODOO_CONFIG), [], "{vendored}");
    }
    let own = write(&root, "mod/static/src/library/x.js", NOT_IN_ODOO_CONFIG);
    assert_eq!(lint(&js_lint, &own, NOT_IN_ODOO_CONFIG), [(13, "no-debugger".to_string())]);

    // Odoo's files are only read: the paths need not exist for the profile to apply.
    let spreadsheet = odoo_path().join("addons/spreadsheet/static/src/o_spreadsheet");
    assert_eq!(lint(&js_lint, &spreadsheet.join("o_spreadsheet.js"), NOT_IN_ODOO_CONFIG), []);
    assert_eq!(lint(&js_lint, &spreadsheet.join("not_generated.js"), NOT_IN_ODOO_CONFIG), [(13, "no-debugger".to_string())]);
}

/// The session builds its lint configs from its config: Odoo's files, which have no project config, get Odoo's profile.
pub fn test_session_lints_with_odoo_profile(session: &odoo_ls_server::threads::SessionInfo) {
    let odoo = session.sync_odoo.config.odoo_path().expect("the test session has an odoo_path");
    let file = Path::new(&odoo).join("addons/web/static/src/core/registry.js");
    let source = &session.sync_odoo.js_lint.setup_for(&file).source;
    assert!(source.starts_with("Odoo's profile"), "{source}");
}
