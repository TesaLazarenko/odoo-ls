//! The declarations the server writes for TypeScript (docs/work/js-impl/DESIGN-C.md, section 5).
//!
//! Two documents at the root of the file system, beside the config document of the project, put what the registry
//! index knows into the types of Odoo: the services of the modules in scope (`useService("x")`, `env.services.x`),
//! the categories nobody types, `env`, the wrapper rule of Odoo 20, `getService`, and the declaration of `patch()`
//! of package A. They are roots of the project, in front of the sorted ones (TypeScript keeps the first declaration
//! of a property), and are never evicted.
//!
//! * [`REGISTRIES_DOC`] has no top-level import or export, so it merges with the `declare module "services"` blocks
//!   of Odoo and declares the global type `OdooLsEnv`;
//! * [`HELPERS_DOC`] is a module (`export {}`), for the augmentation of modules that are JS files.
//!
//! [`sync_declarations`] is called wherever the index, the scope or the facts of the project can change, and sends
//! nothing when nothing did: it compares the generation of the index and the version of the scope with the ones of
//! the last text, and only sends a text that differs from the last sent.

use std::path::Path;

use oxc::allocator::Allocator;
use oxc::ast::ast::{PropertyKey, TSInterfaceDeclaration, TSSignature};
use oxc::ast_visit::{Visit, walk};
use oxc::parser::Parser;
use oxc::span::SourceType;

use crate::core::js_arch_builder::{ImportSource, JsExportKind, JsImportKind};
use crate::core::js_import_graph::resolve_import_specifier;
use crate::core::js_registry::{PluginWrapper, Scope, SEP};
use crate::core::tsserver_paths::patch_declaration;
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet};

/// The document that merges with the `declare module` blocks of Odoo
pub const REGISTRIES_DOC: &str = "odoo-ls.registries.d.ts";
/// The document with the augmentations of JS modules
pub const HELPERS_DOC: &str = "odoo-ls.helpers.d.ts";

/// Whether `path` is the declaration of the registries or the helpers
pub fn is_registry_doc_path(path: &str) -> bool {
    path.rsplit(['/', '\\']).next().is_some_and(|name| name == REGISTRIES_DOC || name == HELPERS_DOC)
}

/// Whether `path` is one of the documents of ours (the two of this module, the members document and the class copies of
/// [`crate::core::js_patches`]): they are internal, no answer may point into them as it is
pub fn is_declaration_doc_path(path: &str) -> bool {
    path.rsplit(['/', '\\']).next().is_some_and(|name| name == REGISTRIES_DOC || name == HELPERS_DOC)
        || crate::core::js_patches::is_members_doc_path(path)
        || crate::core::js_rows::is_rows_doc_path(path)
        || crate::core::js_patches::is_copy_path(path)
}

/// What the files of the Odoo of the project say, found once when the project opens. Decided from files, not from
/// the version, so that the versions in between work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebFacts {
    /// Odoo declares the module `services` (`Services`)
    pub services_module: bool,
    /// `Services` holds the service objects and `ServiceFactories` derives the instances (18 and later); false: it
    /// holds the instances (17)
    pub objects: bool,
    /// Odoo types the categories (`GlobalRegistryCategories`)
    pub categories: bool,
    /// The module of the tests that exports `getService` (20)
    pub get_service: bool,
    /// `Component` of Owl has no `env` for TypeScript (20): the helpers add it
    pub component_env: bool,
    /// The declaration of `patch()` (package A), when Odoo's own lacks `ThisType`
    pub patch: Option<String>,
}

/// The facts of the Odoo whose `paths` the project has.
pub fn web_facts(paths: &HashMap<String, Vec<String>>) -> WebFacts {
    let mut facts = WebFacts { patch: patch_declaration(paths), ..Default::default() };
    let Some(src) = paths.get("@web/*").and_then(|globs| globs.first()).map(|glob| Path::new(glob.strip_suffix('*').unwrap_or(glob)).to_path_buf()) else {
        return facts;
    };
    let read = |path: std::path::PathBuf| std::fs::read_to_string(path).ok();
    if let Some(text) = read(src.join("@types/services.d.ts")) {
        facts.services_module = true;
        facts.objects = text.contains("ServiceFactories");
    } else if let Some(web) = src.parent().and_then(Path::parent)
        && web.join("tooling/types/services.d.ts").is_file()
    {
        facts.services_module = true;
    }
    facts.categories = read(src.join("@types/registry.d.ts")).is_some_and(|text| text.contains("GlobalRegistryCategories"));
    facts.component_env = read(src.join("@types/owl.d.ts")).is_some_and(|text| text.contains("lib/owl/owl"));
    if let Some(web) = src.parent().and_then(Path::parent) {
        let helpers = web.join("static").join("tests");
        facts.get_service = helpers.join("web_test_helpers.js").is_file()
            && read(helpers.join("_framework/app_test_helpers.js")).is_some_and(|text| text.contains("export function getService"));
    }
    facts
}

/// The names of the members of `Services` and of `GlobalRegistryCategories` that the declaration file `text` has
/// (in every interface of those names, whatever module holds it).
pub fn declared_members(path: &str, text: &str) -> (Vec<String>, Vec<String>) {
    if !text.contains("Services") && !text.contains("GlobalRegistryCategories") {
        return (vec![], vec![]);
    }
    let allocator = Allocator::default();
    let source_type = SourceType::from_path(path).unwrap_or_else(|_| SourceType::ts().with_typescript_definition(true));
    let parsed = Parser::new(&allocator, text, source_type).parse();
    let mut found = Members::default();
    found.visit_program(&parsed.program);
    (found.services, found.categories)
}

#[derive(Default)]
struct Members {
    services: Vec<String>,
    categories: Vec<String>,
}

impl<'a> Visit<'a> for Members {
    fn visit_ts_interface_declaration(&mut self, it: &TSInterfaceDeclaration<'a>) {
        let target = match it.id.name.as_str() {
            "Services" => Some(&mut self.services),
            "GlobalRegistryCategories" => Some(&mut self.categories),
            _ => None,
        };
        if let Some(target) = target {
            for member in &it.body.body {
                let key = match member {
                    TSSignature::TSPropertySignature(property) => Some(&property.key),
                    TSSignature::TSMethodSignature(method) => Some(&method.key),
                    _ => None,
                };
                match key {
                    Some(PropertyKey::StaticIdentifier(name)) => target.push(name.name.to_string()),
                    Some(PropertyKey::StringLiteral(name)) => target.extend(name.value.as_str().map(str::to_string)),
                    _ => {}
                }
            }
        }
        walk::walk_ts_interface_declaration(self, it);
    }
}

/// What the text of the two documents is made of
#[derive(Debug, Default)]
pub struct Inputs<'a> {
    pub web: &'a WebFacts,
    /// `ts_check`, or a file under `// @ts-check` is open: `env` stays `any`
    pub checked: bool,
    /// Each service as `(name, type)`, in the order of the names
    pub services: Vec<(String, String)>,
    /// Each category of the first level as `(name, has sub-registries)`
    pub categories: Vec<(String, bool)>,
    /// `patch()` is not declared by an ambient module of the project
    pub patch: bool,
}

impl Default for &WebFacts {
    fn default() -> Self {
        static EMPTY: WebFacts = WebFacts { services_module: false, objects: false, categories: false, get_service: false, component_env: false, patch: None };
        &EMPTY
    }
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// `(registries, helpers)`
pub fn render(inputs: &Inputs) -> (String, String) {
    let web = inputs.web;
    let mut registries = String::from("// odoo-ls: generated from the registries of the modules opened, do not edit.\n");
    if web.services_module && !inputs.services.is_empty() {
        registries.push_str("declare module \"services\" {\n    export interface Services {\n");
        for (name, ty) in &inputs.services {
            registries.push_str(&format!("        {}: {ty};\n", quoted(name)));
        }
        registries.push_str("    }\n}\n");
    }
    if web.categories && !inputs.categories.is_empty() {
        registries.push_str("declare module \"registries\" {\n    export interface GlobalRegistryCategories {\n");
        for (name, has_sub) in &inputs.categories {
            let ty = if *has_sub { "RegistryData<any, Record<string, any>>" } else { "any" };
            registries.push_str(&format!("        {}: {ty};\n", quoted(name)));
        }
        registries.push_str("    }\n}\n");
    }
    if web.services_module && !inputs.services.is_empty() {
        // a service that TypeScript finds empty (`reactive({})`, filled later) is no help to anybody
        registries.push_str("type OdooLsFilled<T> = [keyof T] extends [never] ? ({} extends T ? any : T) : T;\n");
    }
    if inputs.checked {
        registries.push_str("type OdooLsEnv = any;\n");
    } else {
        let services = match (web.services_module, web.objects) {
            (true, true) => "import(\"services\").ServiceFactories & { [name: string]: any }",
            (true, false) => "import(\"services\").Services & { [name: string]: any }",
            _ => "{ [name: string]: any }",
        };
        registries.push_str(&format!(
            "type OdooLsEnv = {{\n    services: {services};\n    bus: any;\n    debug: string;\n    isSmall: boolean;\n    _t: (term: string, ...values: any[]) => string;\n    [key: string]: any;\n}};\n"
        ));
    }
    let mut helpers = String::from("// odoo-ls: generated, do not edit.\nexport {};\n");
    if inputs.patch && let Some(block) = &web.patch {
        helpers.push_str(block);
    }
    if web.get_service && web.services_module {
        helpers.push_str(concat!(
            "declare module \"@web/../tests/web_test_helpers\" {\n",
            "    import { ServiceFactories } from \"services\";\n",
            "    export function getService<T extends keyof ServiceFactories>(name: T): ServiceFactories[T];\n",
            "    export function getService<T>(PluginClass: new (...args: any[]) => T): T;\n",
            "}\n",
        ));
    }
    if web.categories && !inputs.categories.is_empty() {
        // A name the types of Odoo lack makes `category()` answer with the registry of every category at once. An
        // overload for exactly these names, in front of the signature of Odoo, answers `any`; the other names keep
        // their types.
        let names: Vec<String> = inputs.categories.iter().map(|(name, _)| quoted(name)).collect();
        helpers.push_str(&format!(
            "declare module \"@web/core/registry\" {{\n    export interface Registry<T> {{\n        category(subcategory: {}): Registry<any>;\n    }}\n}}\n",
            names.join(" | ")
        ));
    }
    if web.component_env && !inputs.checked {
        helpers.push_str("declare module \"@web/../lib/owl/owl\" {\n    interface Component {\n        env: OdooLsEnv;\n    }\n}\n");
    }
    (registries, helpers)
}

/// What `import("...")` names the file by: `@module/path` for a file of `static/src`, else its path
pub(crate) fn module_spec(path: &str) -> String {
    let stem = path.strip_suffix(".js").or_else(|| path.strip_suffix(".ts")).unwrap_or(path);
    if let Some((before, rest)) = stem.rsplit_once("/static/src/")
        && let Some(module) = before.rsplit('/').next().filter(|module| !module.is_empty())
    {
        return format!("@{module}/{rest}");
    }
    stem.to_string()
}

/// The member of the module that `source` names, as a type-level path: `.name` or `.default`
fn member_of(kind: &JsImportKind) -> String {
    match kind {
        JsImportKind::Named(name) => format!(".{name}"),
        JsImportKind::Default => ".default".to_string(),
    }
}

/// `import("file").member` for what `value` of a record of `file` names, if the module of that file exports it
fn value_reference(session: &SessionInfo, file: &str, name: &str, export: Option<JsExportKind>, import: Option<&ImportSource>) -> Option<(String, String)> {
    if let Some(import) = import {
        let target = resolve_import_specifier(session, &import.specifier, file)?;
        return Some((target, member_of(&import.kind)));
    }
    match export? {
        JsExportKind::Named => Some((file.to_string(), format!(".{name}"))),
        JsExportKind::Default => Some((file.to_string(), ".default".to_string())),
        JsExportKind::None => None,
    }
}

/// The type of the instance of the plugin of a wrapper, and the file that holds it
fn plugin_type(session: &SessionInfo, file: &str, wrapper: &PluginWrapper) -> Option<String> {
    let (target, member) = value_reference(session, file, wrapper.plugin.as_str(), wrapper.export, wrapper.import.as_ref())?;
    Some(format!("import({}){member}", quoted(&module_spec(&target))))
}

/// The type of the value that `wrapper` makes of the service: the plugin without the names the wrapper redefines,
/// and those names as `any`.
fn wrapped_type(session: &SessionInfo, file: &str, wrapper: &PluginWrapper, objects: bool) -> Option<String> {
    let plugin = plugin_type(session, file, wrapper)?;
    // A mapped type that leaves the names out (not `Omit`): it prints as its members, and each member keeps its
    // declaration in the plugin
    let instance = if wrapper.names.is_empty() {
        // the plugin itself: a copy of its members would lose the protected ones, and no longer be an `ORM`
        plugin
    } else {
        let omitted: Vec<String> = wrapper.names.iter().map(|name| quoted(name.as_str())).collect();
        let redefined: Vec<String> = wrapper.names.iter().map(|name| format!("{}: any", quoted(name.as_str()))).collect();
        format!("{{ [K in keyof {plugin} as Exclude<K, {}>]: {plugin}[K] }} & {{ {} }}", omitted.join(" | "), redefined.join("; "))
    };
    Some(if objects { format!("{{ start(): {instance} }}") } else { instance })
}

/// The registration of the service `key` that wins at run time: the one with `force: true`, else the one of the module that
/// depends on the modules of the others. `None` when that cannot be told.
fn winning_registration<'m>(session: &'m SessionInfo, key: &str, scope: &[String]) -> Option<crate::core::js_registry::Found<'m>> {
    let adds: Vec<_> = session.sync_odoo.js_registry.adds(session, "services", key, Scope::Under(scope)).into_iter().filter(|found| !crate::core::js_registry::is_test_path(found.path)).collect();
    if adds.len() <= 1 {
        return adds.into_iter().next();
    }
    let forced: Vec<_> = adds.iter().filter(|found| matches!(found.record.op, crate::core::js_registry::JsKeyOp::Add { force: true })).copied().collect();
    let candidates = if forced.is_empty() { adds } else { forced };
    if candidates.len() == 1 {
        return candidates.into_iter().next();
    }
    // the module whose closure holds the modules of all the others loads last
    let closures: Vec<(Vec<String>, String)> = candidates.iter().map(|found| {
        let closure = crate::core::js_module_scope::module_of_path(session, found.path).map(|module| crate::core::js_module_scope::closure_prefixes(session, module)).unwrap_or_default();
        let own = crate::core::js_patches::module_dir(found.path).map(|dir| format!("{dir}/")).unwrap_or_default();
        (closure, own)
    }).collect();
    let winners: Vec<usize> = (0..candidates.len())
        .filter(|&i| closures.iter().enumerate().all(|(j, (_, own))| i == j || own == &closures[i].1 || closures[i].0.contains(own)))
        .collect();
    // two registrations of one module: the later of the file is not known here
    match winners.as_slice() {
        [one] if closures.iter().enumerate().all(|(j, (_, own))| j == *one || own != &closures[*one].1) => candidates.get(*one).copied(),
        _ => None,
    }
}

/// The services of the modules in `scope` as `(name, type)`: those Odoo does not declare, and those a wrapper redefines.
pub fn service_declarations(session: &SessionInfo, scope: &[String], declared: &HashSet<String>, web: &WebFacts) -> Vec<(String, String)> {
    let index = &session.sync_odoo.js_registry;
    let mut services = vec![];
    for first in index.keys(session, "services", Scope::Under(scope), false) {
        let key = first.record.key.as_str();
        // a key that two modules register: the registration that wins, `any` when it cannot be told
        let Some(found) = winning_registration(session, key, scope) else {
            if !declared.contains(key) {
                services.push((key.to_string(), "any".to_string()));
            }
            continue;
        };
        let record = found.record;
        let value = record.value.as_deref();
        // the file that defines the service: where the value is imported from, else this one
        let (file, name) = match value {
            Some(value) => match (&value.import, &value.name) {
                (Some(import), _) => (resolve_import_specifier(session, &import.specifier, found.path), value.name.as_ref().map(|n| n.as_str().to_string())),
                (None, name) => (Some(found.path.to_string()), name.as_ref().map(|n| n.as_str().to_string())),
            },
            None => (Some(found.path.to_string()), None),
        };
        // the wrapper of the service: the `Object.create` that lies inside its own value, written there or the named constant
        let wrapper = value.and_then(|value| value.object).filter(|_| value.is_some_and(|value| value.import.is_none())).and_then(|object| {
            let wrappers = index.wrappers_in_file(found.path);
            let mut own = wrappers.iter().filter(|wrapper| u32::from(object.start()) <= wrapper.at && wrapper.at < u32::from(object.end()));
            let (one, more) = (own.next()?, own.next());
            if more.is_some() { return None; }
            wrapped_type(session, found.path, one, web.objects)
        });
        let ty = if let Some(wrapper) = wrapper {
            Some(wrapper)
        } else if declared.contains(key) {
            None
        } else {
            let reference = value.zip(name.as_deref()).and_then(|(value, name)| value_reference(session, found.path, name, value.export, value.import.as_ref()));
            let _ = file;
            Some(match reference {
                Some((target, member)) => {
                    let service = format!("typeof import({}){member}", quoted(&module_spec(&target)));
                    let filled = format!("OdooLsFilled<Awaited<ReturnType<({service})[\"start\"]>>>");
                    if web.objects { format!("{{ start(): {filled} }}") } else { filled }
                }
                None => "any".to_string(),
            })
        };
        if let Some(ty) = ty {
            services.push((key.to_string(), ty));
        }
    }
    services.sort();
    services.dedup_by(|a, b| a.0 == b.0);
    services
}

/// The categories of the first level of the modules in `scope` that Odoo does not declare, with whether a category
/// has sub-registries
pub fn category_declarations(session: &SessionInfo, scope: &[String], declared: &HashSet<String>) -> Vec<(String, bool)> {
    let mut top: HashMap<String, bool> = HashMap::default();
    for path in session.sync_odoo.js_registry.declaring_categories(session, Scope::Under(scope)) {
        let (first, nested) = match path.as_str().split_once(SEP) {
            Some((first, _)) => (first, true),
            None => (path.as_str(), false),
        };
        if first.is_empty() || declared.contains(first) {
            continue;
        }
        *top.entry(first.to_string()).or_default() |= nested;
    }
    let mut categories: Vec<(String, bool)> = top.into_iter().collect();
    categories.sort();
    categories
}

/// Sends the two documents when what they are made of changed since the last send; a no-op, and cheap, otherwise.
/// Never rebuilds the project by itself: a document that is not a root yet is staged, and the next
/// `commit_staged_roots` (the open of a file) puts it in the project.
pub fn sync_declarations(session: &mut SessionInfo) {
    let generation = session.sync_odoo.js_registry.generation();
    let Some(bridge) = session.sync_odoo.tsserver_bridge.as_ref() else { return };
    let Some(state) = bridge.declarations_to_send(generation) else {
        crate::core::js_patches::sync(session);
        crate::core::js_rows::sync(session);
        return;
    };
    let services = if state.web.services_module { service_declarations(session, &state.scope, &state.declared_services, &state.web) } else { vec![] };
    let categories = if state.web.categories { category_declarations(session, &state.scope, &state.declared_categories) } else { vec![] };
    let inputs = Inputs { web: &state.web, checked: state.checked, services, categories, patch: !state.patch_declared };
    let (registries, helpers) = render(&inputs);
    if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
        bridge.set_declarations(registries, helpers, state.key);
    }
    crate::core::js_patches::sync(session);
    crate::core::js_rows::sync(session);
}

/// What the bridge hands over to build the text: a copy, so that the session is free to be read
pub struct State {
    pub web: WebFacts,
    pub scope: Vec<String>,
    pub declared_services: HashSet<String>,
    pub declared_categories: HashSet<String>,
    pub checked: bool,
    pub patch_declared: bool,
    pub key: (u64, u64, bool),
}

/// The text of the documents before any module is in scope (only what the files of Odoo say)
pub fn initial_texts(web: &WebFacts, checked: bool, patch_declared: bool) -> (String, String) {
    render(&Inputs { web, checked, patch: !patch_declared, ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_members_come_from_every_interface_of_the_name() {
        let text = r#"
declare module "services" {
    export interface Services {
        action: typeof actionService;
        "public.interactions": typeof x;
    }
}
declare module "registries" {
    interface GlobalRegistryCategories { services: A; "web.x": B }
    export interface Other { nope: 1 }
}
interface Services { late: 1 }
"#;
        let (services, categories) = declared_members("/a/b.d.ts", text);
        assert_eq!(services, ["action", "public.interactions", "late"]);
        assert_eq!(categories, ["services", "web.x"]);
        assert_eq!(declared_members("/a/b.d.ts", "interface Nothing { a: 1 }"), (vec![], vec![]));
    }

    #[test]
    fn specifiers_name_the_module_of_static_src() {
        assert_eq!(module_spec("/odoo/addons/web/static/src/core/orm_plugin.js"), "@web/core/orm_plugin");
        assert_eq!(module_spec("/odoo/addons/web/static/lib/owl/owl.js"), "/odoo/addons/web/static/lib/owl/owl");
    }

    #[test]
    fn the_documents_hold_what_the_facts_allow() {
        let web = WebFacts { services_module: true, objects: true, categories: true, get_service: true, component_env: true, patch: Some("declare module \"x\" {}\n".into()) };
        let inputs = Inputs {
            web: &web,
            checked: false,
            services: vec![("svc".into(), "any".into())],
            categories: vec![("cat".into(), false), ("nested".into(), true)],
            patch: true,
        };
        let (registries, helpers) = render(&inputs);
        assert!(registries.contains("\"svc\": any;"), "{registries}");
        assert!(registries.contains("\"cat\": any;") && registries.contains("\"nested\": RegistryData<any, Record<string, any>>;"), "{registries}");
        assert!(registries.contains("ServiceFactories"), "{registries}");
        assert!(!registries.contains("import ") && !registries.contains("export {"), "no top-level import or export: {registries}");
        assert!(helpers.contains("category(subcategory: \"cat\" | \"nested\"): Registry<any>;"), "{helpers}");
        assert!(helpers.contains("export {};") && helpers.contains("getService") && helpers.contains("env: OdooLsEnv") && helpers.contains("declare module \"x\""), "{helpers}");
        // checked: env stays any, Component untouched
        let (registries, helpers) = render(&Inputs { checked: true, ..inputs });
        assert!(registries.contains("type OdooLsEnv = any;"), "{registries}");
        assert!(!helpers.contains("env: OdooLsEnv"), "{helpers}");
        // Odoo 17: Services holds the instances
        let old = WebFacts { services_module: true, ..Default::default() };
        let (registries, _) = render(&Inputs { web: &old, ..Default::default() });
        assert!(registries.contains("import(\"services\").Services &"), "{registries}");
        assert!(!registries.contains("declare module \"registries\""));
    }
}
