//! Generate `paths` for tsserver's "openExternalProject" command
//! 
//! These map imports in both ways:
//! - An import from "@web/foo" resolves to "addons/web/static/src/foo.js" (or .ts)
//! - when providing import completions to a source in
//!   "addons/web/static/src/foo.js", it gets inserted as @web/foo

use std::path::{Path, PathBuf};
use crate::core::js_utils::{owl_major_version_of_web, read_module_header};
use crate::utils::{HashMap, HashSet, PathSanitizer};

/// The module whose `patch()` the declaration of [`patch_declaration`] augments.
pub const PATCH_MODULE: &str = "@web/core/utils/patch";

/// The declaration for `patch` of [`PATCH_MODULE`], a block of the helpers document of [`crate::core::js_declarations`],
/// when the Odoo of `paths` needs it.
///
/// Odoo 17-19 type `extension` as `U` alone, so `this` in a method of the patch is no more than the object literal, and
/// the class members are lost (18, 19) or the names to override are kept only by luck of `@template {T} U` (17).
/// Odoo 20 writes `U & ThisType<T & U>` in its JSDoc and needs nothing. It is decided from the file, not from a
/// version: no `ThisType` in `patch.js` gives the declaration, and no `patch.js` (the module is not there) gives none.
/// `U extends Partial<T>` keeps the names a patch may override in completion, and `T` the base parameter types.
/// The helpers document is a module, so this augments: it adds an overload to the JSDoc signature of the function (it
/// does not replace it).
pub fn patch_declaration(paths: &HashMap<String, Vec<String>>) -> Option<String> {
    let patch_js = paths.get("@web/*")?.iter()
        .map(|glob| PathBuf::from(glob.strip_suffix('*').unwrap_or(glob)).join("core/utils/patch.js"))
        .find(|file| file.is_file())?;
    if std::fs::read_to_string(&patch_js).ok()?.contains("ThisType") {
        return None;
    }
    Some(format!(
        "// `this` in the methods of a `patch()`. The second overload is for a patch that adds a method that the members document\n// does not have yet: the first one would lose `this` for every method then.\ndeclare module \"{PATCH_MODULE}\" {{\n    type Mine<T, U> = 0 extends (1 & T) ? U : T & U;\n    type Loose<T> = {{ [K in keyof T]?: T[K] extends (...args: infer A) => any ? (...args: A) => any : any }};\n    export function patch<T, U extends Partial<T>>(objToPatch: T, extension: U & ThisType<Mine<T, U>>): () => void;\n    export function patch<T, U extends Loose<T>>(objToPatch: T, extension: U & ThisType<Mine<T, U>>): () => void;\n}}\n"
    ))
}

/// Generate the mapping of paths and glob-patterns to feed the tsserver. e.g.
/// ```ignore
///   "@web/*" -> ["/path/to/addons/web/static/src/*"]
///   "@web/../tests/*" -> ["/path/to/addons/web/static/tests/*"]
///   "@odoo/owl" -> ["/path/to/addons/web/static/src/@types/owl.d.ts"]
///   "@odoo/owl/dist/types/owl" -> ["~/.cache/odoo-ls/typings/owl-2.8.3/owl.d.ts"] (Odoo 18, 19)
/// ```
pub fn generate_paths_map(addon_dirs: &[PathBuf])-> HashMap<String, Vec<String>> {
    let mut paths: HashMap<String, Vec<String>> = HashMap::default();
    for (name, root) in collect_modules(addon_dirs) {
        add_type_declaration_paths(&name, &root, &mut paths);
        add_glob_paths(&name, &root, &mut paths);
        add_lib_paths(&name, &root, &mut paths);
    }
    paths
}

// This has precedence over `add_lib_paths`, so `@odoo/hoot` keeps
// the typed `.d.ts` ahead of `hoot.js` when resolving an import .
fn add_type_declaration_paths(module_name: &str, root: &Path, paths: &mut HashMap<String, Vec<String>>) {
    if module_name != "web" { return }
    for (key, relative) in [
            ("@odoo/owl",  "static/src/@types/owl.d.ts"),
            ("@odoo/hoot", "static/src/@types/hoot.d.ts"),
    ] {
        let file_path = root.join(relative);
        if file_path.is_file() {
            paths.entry(key.to_string()).or_default().push(file_path.sanitize());
        }
    }
    add_owl2_types(root, paths);
}

/// The types of Owl 2 (`dist/types/owl.d.ts` of the npm package `@odoo/owl` 2.8.3).
const OWL2_TYPES: &str = include_str!("../../typings/owl-2.8.3.d.ts");

/// Odoo 17-19 run Owl 2, whose types Odoo does not ship: `@types/owl.d.ts` re-exports
/// `@odoo/owl/dist/types/owl`, the npm package its tooling installs (18, 19), or there is no
/// such file (17). Without the package `Component`, `useState`... are `any`. The package's types
/// are mapped, from `<odoo>/node_modules` if installed there, else the server's copy
/// ([`OWL2_TYPES`]): to `@odoo/owl/dist/types/owl` (18, 19) or to `@odoo/owl` itself (17).
fn add_owl2_types(web: &Path, paths: &mut HashMap<String, Vec<String>>) {
    if owl_major_version_of_web(web) != Some(2) {
        return;
    }
    let installed = web.parent().and_then(Path::parent)
        .map(|odoo| odoo.join("node_modules/@odoo/owl/dist/types/owl.d.ts"))
        .filter(|file| file.is_file());
    let Some(types) = installed.or_else(write_owl2_types) else { return };
    let key = if web.join("static/src/@types/owl.d.ts").is_file() { "@odoo/owl/dist/types/owl" } else { "@odoo/owl" };
    paths.entry(key.to_string()).or_default().push(types.sanitize());
}

/// [`OWL2_TYPES`] as a file of the user's cache directory (written if missing or different, through a
/// rename, as servers may start at the same time).
fn write_owl2_types() -> Option<PathBuf> {
    let dir = crate::utils::odoo_ls_cache_dir("typings")
        .unwrap_or_else(|| std::env::temp_dir().join("odoo-ls").join("typings"))
        // not `owl-2.8.3`: another version of the server, with other text, would swap the file back and forth
        .join("owl-2.8.3-env");
    let file = dir.join("owl.d.ts");
    if std::fs::read_to_string(&file).is_ok_and(|text| text == OWL2_TYPES) {
        return Some(file);
    }
    std::fs::create_dir_all(&dir).ok()?;
    static WRITES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!("owl.d.ts.{}.{n}.tmp", std::process::id()));
    std::fs::write(&tmp, OWL2_TYPES).ok()?;
    if std::fs::rename(&tmp, &file).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    Some(file)
}

/// @foo/* -> addons/foo/static/src/*
/// @foo/../tests/* -> addons/foo/static/tests/*
fn add_glob_paths(module_name: &str, root: &Path, paths: &mut HashMap<String, Vec<String>>) {
    for (key, relative) in [
        (format!("@{module_name}/*"),           "static/src"),
        (format!("@{module_name}/../tests/*"),  "static/tests"),
    ] {
        let dir_path = root.join(relative);
        if dir_path.is_dir() {
            paths.entry(key).or_default().push(dir_path.join("*").sanitize());
        }
    }
}

/// `static/lib` gets no glob: only files with "@odoo-module" header are modules
fn add_lib_paths(module_name: &str, root: &Path, paths: &mut HashMap<String, Vec<String>>) {
    let lib_root = root.join("static/lib");
    for file in collect_js_files(&lib_root) {
        // Skip if no "@odoo-module" header
        let Some(header) = read_module_header(&file) else { continue };
        // Skip if "@odoo-module ignore"
        if header.ignore { continue };
        let abs_path = file.sanitize_cow();
        if let Some(relative_path) = lib_module_path(&lib_root, &file) {
            let key = format!("@{module_name}/../lib/{relative_path}");
            paths.entry(key).or_default().push(abs_path.to_string());
        }
        // alternative name provided by "@odoo-module alias=..."
        if let Some(alias) = header.alias {
            paths.entry(alias).or_default().push(abs_path.to_string());
        }
    }
}

/// The `alias=` names of the `static/lib` files of the module at `root` (with a header, not `ignore`).
pub(crate) fn lib_aliases(root: &Path) -> Vec<String> {
    collect_js_files(&root.join("static/lib")).iter()
        .filter_map(|file| read_module_header(file))
        .filter(|header| !header.ignore)
        .filter_map(|header| header.alias)
        .collect()
}

/// Every Odoo module directory under `addon_dirs`, as `(name, path)`
fn collect_modules(addon_dirs: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut modules = vec![];
    let mut visited = HashSet::default();
    // iterate over addon dirs
    for addon_dir in addon_dirs {
        // dedup addon_dir
        if !visited.insert(addon_dir) { continue };
        let Ok(entries) = std::fs::read_dir(addon_dir) else { continue };
        // iterate over module dirs
        for module_dir in entries.flatten() {
            let path = module_dir.path();
            if !path.join("__manifest__.py").is_file() { continue }
            let name = module_dir.file_name().to_string_lossy().to_string();
            modules.push((name, path))
        }
    }
    modules
}

/// Recursively search js/ts files under dir
pub(crate) fn collect_js_files(dir: &Path) -> Vec<PathBuf> {
    fn collect_js_files_inner(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|typ| typ.is_dir()) {
                if entry.file_name().to_str() != Some("node_modules") {
                    collect_js_files_inner(&path, out);
                }
            } else if matches!(path.extension().and_then(|ext| ext.to_str()), Some("js" | "ts")) {
                out.push(path);
            }
        }
    }
    let mut out = vec![];
    collect_js_files_inner(dir, &mut out);
    out
}

/// `/.../addons/module/static/lib/a/b.js` -> `a/b`.
/// Extension and trailing "/index" dropped, per `url_to_module_path` (`odoo/tools/js_transpiler.py`)
fn lib_module_path(lib_root: &Path, file: &Path) -> Option<String> {
    // remove extension
    let mut path = file.with_extension("");
    // remove trailing index
    if path.file_name().is_some_and(|name| name == "index") {
        path.pop();
    }
    // remove prefix
    Some(path.strip_prefix(lib_root).ok()?.sanitize())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths_of(web_src: &Path) -> HashMap<String, Vec<String>> {
        let mut paths = HashMap::default();
        paths.insert("@web/*".to_string(), vec![web_src.join("*").sanitize()]);
        paths
    }

    fn odoo_with_patch(patch_js: Option<&str>) -> (assert_fs::TempDir, HashMap<String, Vec<String>>) {
        let dir = assert_fs::TempDir::new().unwrap();
        let src = dir.path().join("web/static/src");
        std::fs::create_dir_all(src.join("core/utils")).unwrap();
        if let Some(text) = patch_js {
            std::fs::write(src.join("core/utils/patch.js"), text).unwrap();
        }
        let paths = paths_of(&src);
        (dir, paths)
    }

    #[test]
    fn patch_declaration_is_decided_from_the_jsdoc_of_the_file() {
        let (_dir, paths) = odoo_with_patch(Some("/** @template {Partial<T>} U */\nexport function patch(objToPatch, extension) {}\n"));
        let content = patch_declaration(&paths).expect("no ThisType: declared");
        assert!(content.contains("declare module \"@web/core/utils/patch\""));
        assert!(content.contains("patch<T, U extends Partial<T>>(objToPatch: T, extension: U & ThisType<Mine<T, U>>): () => void;"));
        let (_dir, paths) = odoo_with_patch(Some(" * @param {U & ThisType<T & U>} extension\nexport function patch() {}\n"));
        assert_eq!(patch_declaration(&paths), None, "Odoo has ThisType");
    }

    #[test]
    fn patch_declaration_needs_the_module() {
        let (_dir, paths) = odoo_with_patch(None);
        assert_eq!(patch_declaration(&paths), None, "no patch.js");
        assert_eq!(patch_declaration(&HashMap::default()), None, "no @web");
    }

    #[test]
    fn module_paths_mirror_url_to_module_path() {
        let root = Path::new("/odoo/addons/web/static/lib");
        let path = |file: &str| lib_module_path(root, &root.join(file));
    
        // extension gets removed
        assert_eq!(path("hoot-dom/helpers/time.js").as_deref(), Some("hoot-dom/helpers/time"));
        assert_eq!(path("hoot-dom/hoot-dom.ts").as_deref(), Some("hoot-dom/hoot-dom"));
        // A directory's `index.js` is imported as the directory.
        assert_eq!(path("hoot/index.js").as_deref(), Some("hoot"));
    }

}
