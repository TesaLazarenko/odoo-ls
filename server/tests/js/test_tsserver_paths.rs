//! Unit tests for generate_paths_map, that feeds tsserver's `paths`
//! Depends on the fixtures in test/data/addons

use std::path::PathBuf;

use odoo_ls_server::core::tsserver_paths::generate_paths_map;
use odoo_ls_server::utils::PathSanitizer as _;

/// Only directories with a manifest file are addons. Other directories must not
/// contribute source/test globs, library aliases, or special web declarations.
#[test]
fn non_addon_directories_are_not_mapped() {
    let temp = assert_fs::TempDir::new().unwrap();
    for name in ["valid_addon", "no_manifest", "directory_manifest", "web"] {
        let root = temp.path().join(name);
        for relative in ["static/src/@types", "static/tests", "static/lib"] {
            std::fs::create_dir_all(root.join(relative)).unwrap();
        }
        std::fs::write(root.join("static/lib/helper.js"), format!("/** @odoo-module alias=@fixture/{name} */\n")).unwrap();
        std::fs::write(root.join("static/src/@types/owl.d.ts"), "").unwrap();
        std::fs::write(root.join("static/src/@types/hoot.d.ts"), "").unwrap();
    }
    std::fs::write(temp.path().join("valid_addon/__manifest__.py"), "{}").unwrap();
    std::fs::create_dir(temp.path().join("directory_manifest/__manifest__.py")).unwrap();

    let paths = generate_paths_map(&[temp.path().to_path_buf()]);
    let valid = temp.path().join("valid_addon");
    assert_eq!(paths.get("@valid_addon/*"), Some(&vec![valid.join("static/src/*").sanitize()]));
    assert_eq!(paths.get("@valid_addon/../tests/*"), Some(&vec![valid.join("static/tests/*").sanitize()]));
    assert_eq!(paths.get("@valid_addon/../lib/helper"), Some(&vec![valid.join("static/lib/helper.js").sanitize()]));
    assert_eq!(paths.get("@fixture/valid_addon"), Some(&vec![valid.join("static/lib/helper.js").sanitize()]));
    assert_eq!(paths.len(), 4);
}

/// The fixture addons directory, the only input the map is built from.
fn addons_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons")
}

/// A `module_owl` path, spelled the way `generate_paths_map` writes it.
fn module_owl(relative: &str) -> Vec<String> {
    vec![addons_dir().join("module_owl").join(relative).sanitize()]
}

/// `static/src` is `@module/*` and `static/tests` is `@module/../tests/*`.
/// A folder that does not exist gets no name.
#[test]
fn glob_names_follow_the_static_folders() {
    let paths = generate_paths_map(&[addons_dir()]);
    assert_eq!(paths.get("@module_owl/*"), Some(&module_owl("static/src/*")));
    assert_eq!(paths.get("@module_owl/../tests/*"), Some(&module_owl("static/tests/*")));
    // module_1 has a `static/src` and no `static/tests`
    assert!(paths.contains_key("@module_1/*"));
    assert_eq!(paths.get("@module_1/../tests/*"), None);
    // module_csv has no `static` at all
    assert_eq!(paths.get("@module_csv/*"), None);
}

/// `static/lib` is named one file at a time, and only for the files Odoo treats as modules.
#[test]
fn lib_names_need_an_odoo_module_header() {
    let paths = generate_paths_map(&[addons_dir()]);
    assert_eq!(paths.get("@module_owl/../lib/mini/mini"), Some(&module_owl("static/lib/mini/mini.js")));
    // a directory's `index.js` is named by the directory
    assert_eq!(paths.get("@module_owl/../lib/pkg"), Some(&module_owl("static/lib/pkg/index.js")));
    // no header, so not a module, so no name
    assert_eq!(paths.get("@module_owl/../lib/bundle/bundle"), None);
    // and `static/lib` never gets the glob its siblings get
    assert_eq!(paths.get("@module_owl/../lib/*"), None);
}

/// `alias=` adds a second name. `ignore` takes every name away, the alias included.
#[test]
fn alias_adds_a_name_and_ignore_removes_them() {
    let paths = generate_paths_map(&[addons_dir()]);
    let aliased = module_owl("static/lib/aliased/aliased.js");
    assert_eq!(paths.get("@fixture/aliased"), Some(&aliased));
    assert_eq!(paths.get("@module_owl/../lib/aliased/aliased"), Some(&aliased));
    assert_eq!(paths.get("@fixture/opted_out"), None);
    assert_eq!(paths.get("@module_owl/../lib/opted_out/opted_out"), None);
}

/// Addons can be symlinked into an addons directory. Keep the exposed module
/// name and paths, rather than silently omitting its JavaScript imports.
#[cfg(unix)]
#[test]
fn symlinked_addon_directories_are_mapped() {
    let temp = assert_fs::TempDir::new().unwrap();
    let addons = temp.path().join("addons");
    let real_addon = temp.path().join("actual_name");
    std::fs::create_dir_all(&addons).unwrap();
    std::fs::create_dir_all(real_addon.join("static/src")).unwrap();
    std::fs::create_dir_all(real_addon.join("static/tests")).unwrap();
    std::fs::create_dir_all(real_addon.join("static/lib")).unwrap();
    std::fs::write(real_addon.join("__manifest__.py"), "{}").unwrap();
    std::fs::write(real_addon.join("static/lib/helper.js"), "/** @odoo-module */\n").unwrap();
    let link = addons.join("linked_addon");
    std::os::unix::fs::symlink(&real_addon, &link).unwrap();
    std::os::unix::fs::symlink(temp.path().join("missing"), addons.join("broken")).unwrap();
    std::fs::write(addons.join("not_a_directory"), "").unwrap();

    let paths = generate_paths_map(&[addons]);
    assert_eq!(paths.get("@linked_addon/*"), Some(&vec![link.join("static/src/*").sanitize()]));
    assert_eq!(paths.get("@linked_addon/../tests/*"), Some(&vec![link.join("static/tests/*").sanitize()]));
    assert_eq!(paths.get("@linked_addon/../lib/helper"), Some(&vec![link.join("static/lib/helper.js").sanitize()]));
    assert_eq!(paths.len(), 3);
}

/// Odoo 17-19 run Owl 2, whose types come with the npm package `@odoo/owl`, not with Odoo: `@types/owl.d.ts` re-exports
/// `@odoo/owl/dist/types/owl` (18, 19) or is missing (17). The server maps the package's types (its own copy, unless the
/// package is installed next to Odoo). Odoo 20 types its Owl 3 itself: nothing is added.
#[test]
fn owl2_types_are_mapped_for_the_odoo_versions_on_owl2() {
    let community = PathBuf::from(std::env::var("COMMUNITY_PATH").expect("COMMUNITY_PATH must point at an Odoo checkout"));
    let web = community.join("addons/web");
    let owl_js = std::fs::read_to_string(web.join("static/lib/owl/owl.js")).unwrap();
    let owl_types = web.join("static/src/@types/owl.d.ts");
    let paths = generate_paths_map(&[community.join("addons")]);
    if owl_js.contains("version = \"3.") {
        assert_eq!(paths.get("@odoo/owl"), Some(&vec![owl_types.sanitize()]));
        assert_eq!(paths.get("@odoo/owl/dist/types/owl"), None);
        return;
    }
    let key = if owl_types.is_file() {
        assert_eq!(paths.get("@odoo/owl"), Some(&vec![owl_types.sanitize()]));
        "@odoo/owl/dist/types/owl"
    } else {
        "@odoo/owl"
    };
    let types = paths.get(key).unwrap_or_else(|| panic!("no {key} in {paths:?}"));
    assert_eq!(types.len(), 1, "{types:?}");
    let text = std::fs::read_to_string(&types[0]).unwrap();
    assert!(text.contains("declare class Component<Props = any, Env = OdooLsEnv>"), "{}", types[0]);
    assert!(text.contains("declare function useState<T extends object>(state: T): T;"), "{}", types[0]);
}
