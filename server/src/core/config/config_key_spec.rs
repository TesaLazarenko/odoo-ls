//! The declarative config table: one `FieldSpec` instance per setting. This is
//! the single source of truth — `registry()`, declaration order, and name
//! lookup are all derived from this list (see `spec.rs`).
//!
//! To add a setting: add a `ConfigKey` variant above, then add one `FieldSpec`
//! row here. If it needs custom processing, write a hook function (in the stages
//! module) and attach it with `.stage(Stage::X, my_hook)`.

use super::paths::SymlinkPolicy;
use super::spec::FieldSpec;
use super::value::ConfigValue;

/// All config keys. Hand-written — just identifiers, no logic. Everything about
/// a key (name, kind, default, behavior) lives in its `FieldSpec` row below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfigKey {
    Version,
    Base,
    OdooPath,
    AddonsPaths,
    AddonsMerge,
    PythonPath,
    PythonCommand,
    PathMappings,
    Stdlib,
    AdditionalStubs,
    AdditionalStubsMerge,
    AdditionalLanguages,
    FileCache,
    AstCacheSize,
    ModulesScope,
    DiagMissingImports,
    AcFilterModelNames,
    AutoRefreshDelay,
    DiagnosticSettings,
    DiagnosticFilters,
    NoTypeshedStubs,
    TsServerCommand,
    TypescriptCommand,
    DisableJavascript,
    TsCheck,
    JsLintConfig,
    DisableSemanticTokensPython,
    DisableSemanticTokensJavascript,
    DisableSemanticTokensXml,
}

pub(super) fn specs() -> Vec<FieldSpec> {
    use super::spec::ConfigFieldSpecKind::*;
    use super::spec::MergeRule::*;
    use super::spec::Stage::*;
    use super::stages;
    use ConfigKey::*;

    vec![
        // `$version`/`$base` only feed `${version}`/`${base}` path templates.
        // The paths they expand into are themselves restart-flagged, but a
        // version change can also affect a *non*-restart field (e.g. a
        // `diagnostic_filters` path), so flag them restart-triggering directly
        // to guarantee a version/base change always restarts the server.
        FieldSpec::new(Version, "$version", Str)
            .triggers_restart()
            .local()
            .stage(ResolveVersionValue, super::version::resolve_version_value),
        FieldSpec::new(Base, "$base", Str).triggers_restart().local(),
        FieldSpec::new(OdooPath, "odoo_path", Str)
            .triggers_restart()
            .stage(ResolvePaths, stages::canon_odoo_path)
            .stage(PostMergeProcessing, stages::infer_odoo_path),
        FieldSpec::new(AddonsPaths, "addons_paths", StrList)
            .triggers_restart()
            .merge(ListControlledBy(AddonsMerge))
            .stage(ResolvePaths, stages::canon_addons_paths)
            .stage(AutoDetectPaths, stages::infer_addons),
        FieldSpec::new(AddonsMerge, "addons_merge", MergeMethod).local(),
        // Preserve a symlinked leaf: a venv's `bin/python` is a symlink to the
        // base interpreter, and resolving it would hide the venv from Python's
        // `pyvenv.cfg` detection.
        FieldSpec::new(PythonPath, "python_path", Str)
            .triggers_restart()
            .symlink_policy(SymlinkPolicy::PreserveLeaf)
            .stage(ResolvePaths, stages::canon_python_path)
            .stage(PostMergeProcessing, stages::default_python_path),
        // The interpreter as a command line, for one that needs arguments, e.g.
        // `docker exec -i odoo python3`. Takes precedence over `python_path`. It is run
        // once per start; a container's environment is cached by image (see `python_env`).
        FieldSpec::new(PythonCommand, "python_command", Str).triggers_restart(),
        // `container_path=host_path` entries: where the directories of the interpreter's
        // `sys.path` are on this machine (volumes). Unmapped container directories are
        // copied once per image to the cache directory.
        FieldSpec::new(PathMappings, "path_mappings", StrList)
            .triggers_restart()
            .stage(ResolvePaths, stages::canon_path_mappings),
        FieldSpec::new(Stdlib, "stdlib", Str)
            .default(ConfigValue::str(""))
            .triggers_restart()
            .stage(ResolvePaths, stages::canon_stdlib),
        FieldSpec::new(AdditionalStubs, "additional_stubs", StrList)
            .triggers_restart()
            .merge(ListControlledBy(AdditionalStubsMerge))
            .stage(ResolvePaths, stages::canon_stubs),
        FieldSpec::new(AdditionalStubsMerge, "additional_stubs_merge", MergeMethod).local(),
        FieldSpec::new(AdditionalLanguages, "additional_languages", StrList)
            .stage(PostMergeProcessing, stages::expand_languages),
        FieldSpec::new(FileCache, "file_cache", Bool).default(ConfigValue::bool(true)),
        // Budget, in MB, for parsed Python ASTs and source texts kept in RAM for files
        // that are not open in the editor. Least recently used ones are dropped beyond it
        // and re-read/re-parsed from disk on demand. 0 keeps everything (legacy behaviour).
        FieldSpec::new(AstCacheSize, "ast_cache_size", U64).default(ConfigValue::u64(128)),
        // "dependencies" (default): load only the modules that the workspace modules need
        // (their `depends`, recursively, plus the `auto_install` modules they trigger); the
        // others stay on disk, known through the persistent module index (manifests and
        // declared models). "all": load every module found in the addons paths (as before).
        FieldSpec::new(ConfigKey::ModulesScope, "modules_scope", super::spec::ConfigFieldSpecKind::ModulesScope)
            .default(ConfigValue::str("dependencies"))
            .triggers_restart(),
        FieldSpec::new(DiagMissingImports, "diag_missing_imports", DiagImportsMode)
            .default(ConfigValue::str("all")),
        FieldSpec::new(AcFilterModelNames, "ac_filter_model_names", Bool)
            .default(ConfigValue::bool(true)),
        FieldSpec::new(AutoRefreshDelay, "auto_refresh_delay", U64).default(ConfigValue::u64(1000)),
        FieldSpec::new(DiagnosticSettings, "diagnostic_settings", DiagSettings),
        FieldSpec::new(DiagnosticFilters, "diagnostic_filters", DiagFilters)
            .stage(ResolvePaths, stages::expand_filter_patterns),
        FieldSpec::new(NoTypeshedStubs, "no_typeshed_stubs", Bool)
            .default(ConfigValue::bool(false))
            .triggers_restart(),
        // The command of `tsc` of TypeScript 7.1 or later; the server appends `--lsp --stdio`. No default here: unset, the
        // command is `tsc` (see `ConfigEntry::typescript_command`), and an empty value disables TypeScript.
        FieldSpec::new(TypescriptCommand, "typescript_command", Str)
            .triggers_restart(),
        // Old name of `typescript_command`: still read, with a warning at init.
        FieldSpec::new(TsServerCommand, "tsserver_command", Str)
            .triggers_restart(),
        // Turns off all frontend-asset processing: no TypeScript process, no JS/TS
        // files or Owl XML templates from manifest asset bundles are parsed or
        // added to the symbol table, no JS diagnostics/features.
        FieldSpec::new(DisableJavascript, "disable_javascript", Bool)
            .default(ConfigValue::bool(false))
            .triggers_restart(),
        FieldSpec::new(TsCheck, "ts_check", Bool)
            .triggers_restart()
            .default(ConfigValue::bool(false)),
        // The lint config of every JS file: an `.oxlintrc.json` (name containing `oxlintrc`), or an
        // ESLint config in JSON, e.g. Odoo's `addons/web/tooling/_eslintrc.json`. Unset: the project's
        // nearest `.oxlintrc.json` / `.eslintrc.json`, else Odoo's profile (see `core::js_lint`).
        FieldSpec::new(JsLintConfig, "js_lint_config", Str)
            .triggers_restart()
            .stage(ResolvePaths, stages::canon_file_path),
        FieldSpec::new(DisableSemanticTokensPython, "disable_semantic_tokens_python", Bool)
            .default(ConfigValue::bool(false)),
        FieldSpec::new(DisableSemanticTokensJavascript, "disable_semantic_tokens_javascript", Bool)
            .default(ConfigValue::bool(false)),
        FieldSpec::new(DisableSemanticTokensXml, "disable_semantic_tokens_xml", Bool)
            .default(ConfigValue::bool(false)),
    ]
}
