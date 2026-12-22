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
    let disabled = "/* eslint-disable */\nconsole.log(1);\n";
    assert_eq!(rules(&lint(&js_lint, &file, disabled)), ["no-console"], "noInlineConfig");
    assert_eq!(lint(&js_lint, root.child("eslint/a.js").path(), disabled), []);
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

/// The rules `eslint-config-prettier` turns off, by its short and its long name.
#[test]
fn test_js_lint_extends_prettier() {
    let root = TempDir::new().unwrap();
    let source = "export function f(a) {\n    if (a) return 1;\n    debugger;\n}\n";
    for (name, found) in [("prettier", &["no-debugger"][..]), ("eslint-config-prettier", &["no-debugger"]), ("./none.json", &["curly", "no-debugger"])] {
        write(&root, "base.json", r#"{"rules": {"curly": "error", "no-debugger": "error"}}"#);
        write(&root, "none.json", "{}");
        write(&root, ".eslintrc.json", &format!(r#"{{"root": true, "extends": ["./base.json", "{name}"], "parserOptions": {{"sourceType": "module"}}}}"#));
        let file = write(&root, "a.js", source);
        assert_eq!(rules(&lint(&JsLint::new(None, None), &file, source)), found, "{name}");
    }
}

/// The overrides that hold for a file are those ESLint 8 takes: patterns of minimatch relative to the directory of the
/// config, `extends` and `overrides` of an override, the options of the nearest earlier one for a bare severity.
#[test]
fn test_js_lint_overrides_of_a_file() {
    let root = TempDir::new().unwrap();
    let js_lint = JsLint::new(None, None);
    let source = "debugger;\nconsole.log(1);\n";
    let found = |name: &str, overrides: &str, file: &str| {
        write(&root, &format!("{name}/.eslintrc.json"), &format!("{{\"root\": true, \"rules\": {{\"no-console\": \"error\", \"no-debugger\": \"error\"}}, \"overrides\": [{overrides}]}}"));
        let file = write(&root, &format!("{name}/{file}"), source);
        lint(&js_lint, &file, source).into_iter().map(|(_, rule)| rule).collect::<Vec<_>>()
    };
    let anchored = r#"{"files": ["./*.js"], "excludedFiles": ["./b.js"], "rules": {"no-debugger": "off"}}"#;
    assert_eq!(found("anchored", anchored, "a.js"), ["no-console"]);
    assert_eq!(found("anchored", anchored, "b.js"), ["no-debugger", "no-console"]);
    assert_eq!(found("anchored", anchored, "sub/a.js"), ["no-debugger", "no-console"]);
    let list = r#"{"files": ["@(a|b).js", "!*.js"], "rules": {"no-debugger": "off"}}"#;
    assert_eq!(found("list", list, "sub/b.js"), ["no-console"]);
    assert_eq!(found("list", list, "c.js"), ["no-debugger", "no-console"]);
    let options = r#"{"files": ["*.js"], "rules": {"no-console": ["error", {"allow": ["log"]}]}}, {"files": ["b.js"], "rules": {"no-console": "warn"}}"#;
    assert_eq!(found("options", options, "b.js"), ["no-debugger"]);
    write(&root, "inner/off.json", r#"{"rules": {"no-debugger": "off"}, "overrides": [{"files": ["b.js"], "rules": {"no-console": "off"}}]}"#);
    let inner = r#"{"files": ["sub/*.js"], "extends": "./off.json", "overrides": [{"files": ["c.js"], "rules": {"no-debugger": "error"}}]}"#;
    assert_eq!(found("inner", inner, "sub/a.js"), ["no-console"]);
    assert_eq!(found("inner", inner, "sub/b.js"), [""; 0]);
    assert_eq!(found("inner", inner, "sub/c.js"), ["no-debugger", "no-console"]);
    assert_eq!(found("inner", inner, "b.js"), ["no-debugger", "no-console"]);
}

/// `ignorePatterns` of a cascade are one list: a nearer config takes back what a farther one ignores. Files and
/// directories that start with a dot are ignored, as `node_modules`.
#[test]
fn test_js_lint_ignored_files() {
    let root = TempDir::new().unwrap();
    let js_lint = JsLint::new(None, None);
    write(&root, ".eslintrc.json", r#"{"root": true, "rules": {"no-debugger": "error"}, "ignorePatterns": ["*.gen.js", "!.kept.js"]}"#);
    write(&root, "sub/.eslintrc.json", r#"{"ignorePatterns": ["!a.gen.js", "b.js"]}"#);
    for (name, linted) in [
        ("a.js", true), ("a.gen.js", false), ("sub/a.gen.js", true), ("sub/c.gen.js", false), ("sub/b.js", false), ("sub/x/b.js", false),
        ("b.js", true), (".a.js", false), (".kept.js", true), ("sub/.x/a.js", false), ("node_modules/x/a.js", false),
    ] {
        let file = write(&root, name, "debugger;\n");
        assert_eq!(lint(&js_lint, &file, "debugger;\n").len(), usize::from(linted), "{name}");
    }
}

/// The patterns of the config the client gives (`js_lint_config`) and the default ignores are relative to the workspace
/// folder, as ESLint run there with `--config`.
#[test]
fn test_js_lint_patterns_of_the_folder() {
    let root = TempDir::new().unwrap();
    let source = "debugger;\n";
    let config = write(&root, "ws/tools/eslintrc.json", r#"{"rules": {"no-debugger": "error"}, "ignorePatterns": ["/addons/gen/"],
        "overrides": [{"files": ["**/tests/**/*.js", "addons/*/top.js"], "rules": {"no-debugger": "off"}}, {"files": ["sub/**/", "*/"], "rules": {"no-debugger": "off"}}]}"#);
    let js_lint = JsLint::new(Some(config), None);
    js_lint.set_folders([root.child("ws").path().to_path_buf()]);
    for (name, linted) in [("addons/m/src/a.js", true), ("addons/m/tests/a.js", false), ("addons/m/top.js", false), ("addons/gen/a.js", false), ("sub/a.js", true), (".x/a.js", false)] {
        let file = write(&root, &format!("ws/{name}"), source);
        assert_eq!(lint(&js_lint, &file, source).len(), usize::from(linted), "{name}");
    }
    // a folder below a directory that starts with a dot
    write(&root, "repo/.eslintrc.json", r#"{"rules": {"no-debugger": "error"}}"#);
    write(&root, "repo/.worktrees/one/.eslintrc.json", r#"{"rules": {"no-console": "error"}}"#);
    let js_lint = JsLint::new(None, None);
    js_lint.set_folders([root.child("repo/.worktrees/one").path().to_path_buf()]);
    for (name, linted) in [("a.js", true), (".x/a.js", false), ("node_modules/a.js", false)] {
        let file = write(&root, &format!("repo/.worktrees/one/{name}"), source);
        assert_eq!(lint(&js_lint, &file, source).len(), usize::from(linted), "{name}");
    }
    // what a config above it ignores is of the directory of that config
    write(&root, "repo/.eslintrc.json", r#"{"rules": {"no-debugger": "error"}, "ignorePatterns": ["*.min.js"]}"#);
    let js_lint = JsLint::new(None, None);
    js_lint.set_folders([root.child("repo/.worktrees/one").path().to_path_buf()]);
    assert_eq!(lint(&js_lint, root.child("repo/.worktrees/one/a.js").path(), source), []);
}

/// A byte order mark is not of the text of a file: the rule about it reads the file.
#[test]
fn test_js_lint_byte_order_mark() {
    let root = TempDir::new().unwrap();
    let source = "debugger;\n";
    for (name, rule, marked, unmarked) in [
        ("never", r#""unicode-bom": "error""#, &["unicode-bom", "no-debugger"][..], &["no-debugger"][..]),
        ("always", r#""unicode-bom": ["error", "always"]"#, &["no-debugger"], &["unicode-bom", "no-debugger"]),
        ("off", r#""unicode-bom": "off""#, &["no-debugger"], &["no-debugger"]),
    ] {
        write(&root, &format!("{name}/.eslintrc.json"), &format!(r#"{{"root": true, "rules": {{"no-debugger": "error", {rule}}}}}"#));
        let js_lint = JsLint::new(None, None);
        let file = write(&root, &format!("{name}/marked.js"), &format!("\u{feff}{source}"));
        let text = odoo_ls_server::utils::read_source(&file).unwrap();
        assert_eq!(text, source);
        let mut found = rules(&lint(&js_lint, &file, &text)).into_iter().map(str::to_string).collect::<Vec<_>>();
        found.sort_by_key(|rule| rule == "no-debugger");
        assert_eq!(found, marked, "{name}");
        let file = write(&root, &format!("{name}/unmarked.js"), source);
        let mut found = rules(&lint(&js_lint, &file, source)).into_iter().map(str::to_string).collect::<Vec<_>>();
        found.sort_by_key(|rule| rule == "no-debugger");
        assert_eq!(found, unmarked, "{name}");
    }
    // the mark is at the start of the file: a comment that turns its rule off there turns it off, as ESLint does
    write(&root, "directives/.eslintrc.json", r#"{"root": true, "rules": {"no-debugger": "error", "unicode-bom": "error"}}"#);
    let js_lint = JsLint::new(None, None);
    let mut wrong = vec![];
    for (index, (text, expected)) in [
        ("/* eslint-disable */\ndebugger;\n", &[][..]),
        ("/* eslint-disable unicode-bom */\ndebugger;\n", &["no-debugger"][..]),
        ("/* eslint-disable no-console, unicode-bom -- marked by the tool */\ndebugger;\n", &["no-debugger"][..]),
        ("debugger; // eslint-disable-line unicode-bom\n", &["no-debugger"][..]),
        ("/* eslint-disable no-debugger */\ndebugger;\n", &["unicode-bom"][..]),
        ("debugger;\n/* eslint-disable unicode-bom */\n", &["unicode-bom", "no-debugger"][..]),
        // as ESLint reads directives: a name may be quoted, a description follows ` -- ` (spaces around), an
        // `eslint-disable-line` comment on two lines (also through U+2028) applies to none
        ("/* eslint-disable \"unicode-bom\" */\ndebugger;\n", &["no-debugger"][..]),
        ("/* eslint-disable unicode-bom--reason */\ndebugger;\n", &["unicode-bom", "no-debugger"][..]),
        ("debugger; // eslint-disable-line unicode-bom-- see below\n", &["unicode-bom", "no-debugger"][..]),
        ("/* eslint-disable-line unicode-bom\n */\ndebugger;\n", &["unicode-bom", "no-debugger"][..]),
        ("/* eslint-disable-line\u{2028}unicode-bom */\ndebugger;\n", &["unicode-bom", "no-debugger"][..]),
        // the spaces of JavaScript: U+0085 is none, the byte order mark is one
        ("/* eslint-disable\u{85}unicode-bom */\ndebugger;\n", &["unicode-bom", "no-debugger"][..]),
        ("/* eslint-disable \u{feff}unicode-bom */\ndebugger;\n", &["no-debugger"][..]),
        ("/* eslint-disable unicode-bom\u{feff}--\u{feff}why */\ndebugger;\n", &["no-debugger"][..]),
    ].into_iter().enumerate() {
        let file = write(&root, &format!("directives/marked{index}.js"), &format!("\u{feff}{text}"));
        let text = odoo_ls_server::utils::read_source(&file).unwrap();
        let mut found = rules(&lint(&js_lint, &file, &text)).into_iter().map(str::to_string).collect::<Vec<_>>();
        found.sort_by_key(|rule| rule == "no-debugger");
        if found != expected {
            wrong.push(format!("{text}: {found:?}"));
        }
    }
    // a config of Prettier turns it off
    for extended in ["prettier", "plugin:prettier/recommended"] {
        let dir = extended.replace([':', '/'], "_");
        write(&root, &format!("{dir}/base.json"), r#"{"rules": {"no-debugger": "error", "unicode-bom": "error"}}"#);
        write(&root, &format!("{dir}/.eslintrc.json"), &format!(r#"{{"root": true, "extends": ["./base.json", "{extended}"]}}"#));
        let js_lint = JsLint::new(None, None);
        let file = write(&root, &format!("{dir}/marked.js"), &format!("\u{feff}{source}"));
        let text = odoo_ls_server::utils::read_source(&file).unwrap();
        let found = rules(&lint(&js_lint, &file, &text)).join(", ");
        if found != "no-debugger" {
            wrong.push(format!("{extended}: {found}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `root: true` of a config that the config of a directory extends ends the cascade too; a list that has to be tried in
/// many ways ends.
#[test]
fn test_js_lint_root_of_extended_config() {
    let root = TempDir::new().unwrap();
    let js_lint = JsLint::new(None, None);
    write(&root, ".eslintrc.json", r#"{"rules": {"no-console": "error"}}"#);
    write(&root, "ws/.eslintrc.json", r#"{"extends": "./base.json", "overrides": [{"files": ["+(*|a*|*b).ts"], "rules": {"no-debugger": "off"}}]}"#);
    write(&root, "ws/base.json", r#"{"root": true, "rules": {"no-debugger": "error"}}"#);
    let source = "console.log(1);\ndebugger;\n";
    let file = write(&root, "ws/a_long_name_of_a_file_a_long_name_of_a_file.js", source);
    assert_eq!(lint(&js_lint, &file, source), [(2, "no-debugger".to_string())]);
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
    js_lint.set_folders([root.child("repo").path().to_path_buf()]);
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

/// Odoo's profile runs the rules oxc does not enable by default (search 07: `odoo_rules.js`), and the server
/// checks `PrivateIdentifier` itself: the same lines as ESLint with Odoo's configuration.
#[test]
fn test_js_lint_odoo_rules() {
    const ODOO_RULES: &str = "/** @odoo-module **/
import { a } from \"./not_in_odoo_config\";
import { b } from \"./not_in_odoo_config\";
// rules of Odoo's configuration that the server does not run
export function curlyMissing(x) {
    if (x) return a;
    let neverReassigned = b;
    return neverReassigned;
}
export function undefinedGlobal() {
    return someUndeclaredGlobal + 1;
}
export function restrictedGlobal() {
    return event.target;
}
export function caseDeclaration(k) {
    switch (k) {
        case 1:
            const value = 2;
            return value;
    }
    return 0;
}
export function prototypeBuiltin(o) {
    return o.hasOwnProperty(\"x\");
}
export function emptyBlock(x) {
    if (x) {
    }
}
";
    const PRIVATE_AND_DUPE: &str = "/** @odoo-module **/
// Odoo: \"no-restricted-syntax\": [\"error\", \"PrivateIdentifier\"]; \"no-dupe-args\"
export class Counter {
    #count = 0;
    increment() {
        this.#count++;
        return this.#count;
    }
}
";
    let root = TempDir::new().unwrap();
    let js_lint = JsLint::new(None, Some(odoo_path()));
    let rules_file = write(&root, "mod/static/src/odoo_rules.js", ODOO_RULES);
    assert_eq!(
        lint_with_severity(&js_lint, &rules_file, ODOO_RULES),
        [
            (3, "no-duplicate-imports".to_string(), Severity::Warning),
            (6, "curly".to_string(), Severity::Warning),
            (7, "prefer-const".to_string(), Severity::Warning),
            (11, "no-undef".to_string(), Severity::Warning),
            (14, "no-restricted-globals".to_string(), Severity::Warning),
            (19, "no-case-declarations".to_string(), Severity::Warning),
            (25, "no-prototype-builtins".to_string(), Severity::Warning),
            (28, "no-empty".to_string(), Severity::Warning),
        ],
        "{:?}",
        lint_with_severity(&js_lint, &rules_file, ODOO_RULES)
    );
    let private_file = write(&root, "mod/static/src/private_and_dupe.js", PRIVATE_AND_DUPE);
    assert_eq!(
        lint(&js_lint, &private_file, PRIVATE_AND_DUPE),
        [
            (4, "no-restricted-syntax".to_string()),
            (6, "no-restricted-syntax".to_string()),
            (7, "no-restricted-syntax".to_string()),
        ]
    );

    // `/* global ... */` comments declare names; `off` leaves one undefined, and browser/Odoo globals are from env.
    let globals = "/** @odoo-module **/
/* global owl, Stripe: readonly */
/* globals Symbol: false, WeakMap: false */
/* global disabled: off -- see the docs */
export function useGlobals() {
    return [owl.x, Stripe, Symbol, WeakMap, window, odoo, disabled];
}
";
    let globals_file = write(&root, "mod/static/src/globals.js", globals);
    assert_eq!(lint(&js_lint, &globals_file, globals), [(6, "no-undef".to_string())]);

    // names separated by spaces, spaces around the colon, and the globals of workers, which are not in `browser`
    let spaced = "/** @odoo-module **/
/* global first second : readonly, third:off fourth */
export function useSpaced() {
    return [first, second, fourth, registerProcessor];
}
export function useOff() {
    return third;
}
";
    let spaced_file = write(&root, "mod/static/src/spaced.js", spaced);
    assert_eq!(lint(&js_lint, &spaced_file, spaced), [(7, "no-undef".to_string())]);

    // the comments of ESLint turn off the check of the server as they do a rule of oxc
    let disabled = "/** @odoo-module **/
export class Disabled {
    #reported = 0;
    #line = 0; // eslint-disable-line no-restricted-syntax
    // eslint-disable-next-line no-restricted-syntax -- needed
    #next = 0;
    // eslint-disable-next-line no-undef
    #otherRule = 0;
    /* eslint-disable no-restricted-syntax */
    #block = 0;
    /* eslint-enable no-restricted-syntax */
    #after = 0;
}
";
    let disabled_file = write(&root, "mod/static/src/disabled.js", disabled);
    let private_lines: Vec<_> = lint(&js_lint, &disabled_file, disabled)
        .into_iter()
        .filter(|(_, rule)| rule == "no-restricted-syntax")
        .map(|(line, _)| line)
        .collect();
    assert_eq!(private_lines, [3, 8, 12]);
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

/// ESLint reads a severity in any case; a rule with a severity that ESLint, or oxlint for its own config, does not read
/// is skipped alone.
#[test]
fn test_js_lint_unknown_severity() {
    let root = TempDir::new().unwrap();
    root.child("eslint/.eslintrc.json").write_str(r#"{"root": true, "extends": "eslint:recommended",
        "env": {"browser": true},
        "rules": {"no-console": "error", "no-alert": "Error", "no-debugger": "OFF", "no-var": true}}"#).unwrap();
    root.child("native/.oxlintrc.json").write_str(r#"{
        "rules": {"no-console": "error", "no-alert": "Error", "no-var": true, "no-debugger": "off"}}"#).unwrap();
    let js_lint = JsLint::new(None, None);
    let source = "export function f() { var a = 1; console.log(a); alert(a); debugger; }\n";
    let found = |name: &str| {
        let file = write(&root, name, source);
        lint(&js_lint, &file, source).into_iter().map(|(_, rule)| rule).collect::<Vec<_>>()
    };
    assert_eq!(found("eslint/a.js"), ["no-alert", "no-console"]);
    assert_eq!(found("native/a.js"), ["no-console"]);
}

/// The client is asked to watch what a config extends: an `.oxlintrc.json`, also one that cannot be used, and Odoo's
/// profile, with the profile itself where the workspace does not hold it.
#[test]
fn test_js_lint_watches_extended_configs() {
    let root = TempDir::new().unwrap();
    let file = |relative: &str, source: &str| write(&root, relative, source);
    file("repo/.oxlintrc.json", r#"{"extends": ["./config/base.json"]}"#);
    let base = file("repo/config/base.json", r#"{"extends": ["./deeper.json"], "rules": {"no-console": "error"}}"#);
    let deeper = file("repo/config/deeper.json", "{}");
    file("repo/broken/.oxlintrc.json", r#"{"extends": ["./bad.json"]}"#);
    let bad = file("repo/broken/bad.json", "{");
    let profile = file("odoo/addons/web/tooling/_eslintrc.json", r#"{"extends": "./shared.json"}"#);
    let shared = file("odoo/addons/web/tooling/shared.json", "{}");
    let js_lint = JsLint::new(None, Some(root.child("odoo").path().to_path_buf()));
    js_lint.set_folders([root.child("repo").path().to_path_buf()]);
    let watched = || {
        let mut files = js_lint.take_unwatched();
        files.sort();
        files
    };

    let source = "console.log(1);\n";
    let linted = file("repo/static/src/a.js", source);
    assert_eq!(lint(&js_lint, &linted, source), [(1, "no-console".to_string())]);
    assert_eq!(watched(), [base.clone(), deeper.clone()]);
    assert!(js_lint.is_config(&base) && js_lint.is_config(&deeper));

    // the broken one falls back to Odoo's profile
    let linted = file("repo/broken/a.js", source);
    assert!(js_lint.setup_for(&linted).source.starts_with("Odoo's profile"));
    assert_eq!(watched(), [profile, shared, bad.clone()]);
    assert!(js_lint.is_config(&bad));
}

/// The names of the configs are watched by the client in the workspace folders only: the others are asked for.
#[test]
fn test_js_lint_watches_configs_outside_the_workspace() {
    let root = TempDir::new().unwrap();
    let above = write(&root, ".eslintrc.json", r#"{"root": true}"#);
    write(&root, "repo/.eslintrc.json", r#"{"rules": {"no-debugger": "error"}}"#);
    let js_lint = JsLint::new(None, None);
    js_lint.set_folders([root.child("repo").path().to_path_buf()]);
    js_lint.setup_for(&write(&root, "repo/a.js", ""));
    assert_eq!(js_lint.take_unwatched(), [above]);
}

/// The session builds its lint configs from its config: Odoo's files, which have no project config, get Odoo's profile.
pub fn test_session_lints_with_odoo_profile(session: &odoo_ls_server::threads::SessionInfo) {
    let odoo = session.sync_odoo.config.odoo_path().expect("the test session has an odoo_path");
    let file = Path::new(&odoo).join("addons/web/static/src/core/registry.js");
    let source = &session.sync_odoo.js_lint.setup_for(&file).source;
    assert!(source.starts_with("Odoo's profile"), "{source}");
}
