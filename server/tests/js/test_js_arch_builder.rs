use oxc::{allocator::Allocator, parser::Parser, span::SourceType};

use odoo_ls_server::{core::file_mgr::parse_js, core::js_lint::JsLint, core::js_arch_builder::{ComponentDescriptor, JsImportKind, SuperClassRef, visit_file}, utils::HashMap};

/// Parse `source` as a `.js` file and run the OWL arch-builder visitor on it,
/// mirroring what `FileInfo::build_js_ast` does before semantic analysis.
///
/// Each template ref carries a byte `range` covering only the string content
/// (surrounding quotes excluded), the xml_id, and the enclosing class name.
fn visit(source: &str) -> Vec<ComponentDescriptor> {
    let path = "owl_component.js";
    let source_type = SourceType::from_path(path).unwrap_or_default();
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, source_type).parse();
    assert!(ret.diagnostics.is_empty(), "unexpected parse errors: {:?}", ret.diagnostics);
    let program = allocator.alloc(ret.program);
    // No exported-symbol map needed here: these tests only assert template/class detection.
    let (descriptors, _decls, _inline_templates) = visit_file(program, path, &HashMap::default(), &HashMap::default());
    descriptors
}

/// The templates a file registers at run time: the keys of a `templates: {...}` object, quoted, computed or plain.
#[test]
fn test_inline_templates_are_collected() {
    let source = "mountWithCleanup(Parent, {\n    templates: {\n        [\"recursive.Template\"]: `<div/>`,\n        \"other.Template\": `<span/>`,\n        plain: `<p/>`,\n    },\n    props: { templates: 1 },\n});\n";
    let path = "owl_component.js";
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, SourceType::from_path(path).unwrap_or_default()).parse();
    let program = allocator.alloc(ret.program);
    let (_, _, inline_templates) = visit_file(program, path, &HashMap::default(), &HashMap::default());
    assert_eq!(inline_templates, ["recursive.Template", "other.Template", "plain"]);
}


/// `static template = "..."` inside a class body should be picked up as a `JsTemplateRef`,
/// with the range covering only the string content (quotes excluded).
#[test]
fn test_static_template_is_detected() {
    let source = "export class Counter extends Component {\n    static template = \"module_owl.Counter\";\n}\n";
    let components = visit(source);
    let refs = components.iter().filter_map(|d| d.template.as_ref()).collect::<Vec<_>>();
    assert_eq!(components.len(), 1, "expected exactly one component, got {:?}", components);
    assert_eq!(refs.len(), 1, "expected exactly one template ref, got {:?}", refs);
    assert_eq!(refs[0].t_name, "module_owl.Counter");
    assert_eq!(components[0].class_name, "Counter");
    // range should exclude the surrounding quotes
    let start: usize = refs[0].range.start().to_usize();
    let end: usize = refs[0].range.end().to_usize();
    assert_eq!(&source[start..end], "module_owl.Counter");
}

/// Single-quoted template strings should be detected the same way as double-quoted ones.
#[test]
fn test_static_template_single_quotes() {
    let source = "export class Counter extends Component {\n    static template = 'module_owl.Counter';\n}\n";
    let components = visit(source);
    let refs = components.iter().filter_map(|d| d.template.as_ref()).collect::<Vec<_>>();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].t_name, "module_owl.Counter");
}

/// A `template` property that isn't `static`, or isn't a plain string literal, must not be
/// mistaken for an OWL template reference.
#[test]
fn test_non_static_or_non_literal_template_is_ignored() {
    let source = "export class Counter extends Component {\n    template = \"not.static\";\n    static template = someHelper();\n}\n";
    let components = visit(source);
    assert_eq!(components.len(), 1, "expected exactly one component, got {:?}", components);
    let refs = components.iter().filter_map(|d| d.template.as_ref()).collect::<Vec<_>>();
    assert!(refs.is_empty(), "expected no template refs, got {:?}", refs);
}

/// Multiple OWL components in the same file should each produce their own template ref
#[test]
fn test_multiple_components_in_one_file() {
    let source = concat!(
        "export class Counter extends Component {\n",
        "    static template = \"module_owl.Counter\";\n",
        "}\n",
        "export class Display extends Component {\n",
        "    static template = \"module_owl.Display\";\n",
        "}\n",
    );
    let components = visit(source);
    assert_eq!(components.len(), 2);
    assert_eq!(components[0].class_name, "Counter");
    assert_eq!(components[0].template.as_ref().unwrap().t_name, "module_owl.Counter");
    assert_eq!(components[1].class_name, "Display");
    assert_eq!(components[1].template.as_ref().unwrap().t_name, "module_owl.Display");
}

/// `{class} -> none`, `{class} -> local {name}`, `{class} -> named {name} from {specifier}`
/// or `{class} -> default from {specifier}`, in source order. Goes through the real parse, so
/// the import bindings come from OXC's module record, not from a hand-written map.
fn super_refs(source: &str) -> Vec<String> {
    let parsed = parse_js(source, "owl_component.js", &JsLint::default());
    assert!(parsed.syntax_diagnostics.is_empty(), "unexpected parse errors: {:?}", parsed.syntax_diagnostics);
    parsed.component_descriptors
        .iter()
        .map(|descriptor| {
            let super_class = match &descriptor.super_class {
                None => "none".to_string(),
                Some(SuperClassRef::Local(name)) => format!("local {name}"),
                Some(SuperClassRef::Imported(import)) => match &import.kind {
                    JsImportKind::Named(name) => format!("named {name} from {}", import.specifier),
                    JsImportKind::Default => format!("default from {}", import.specifier),
                },
            };
            format!("{} -> {super_class}", descriptor.class_name)
        })
        .collect()
}

/// `extends X` must record where `X` comes from, not just its local spelling: an alias binds a
/// name that no file declares, and two modules may export the same name.
#[test]
fn test_super_class_records_where_the_name_comes_from() {
    let source = concat!(
        "import { Base } from \"@web/base\";\n",
        "import { Hook as Alias } from \"./hooks\";\n",
        "import Owl from \"@odoo/owl\";\n",
        "import * as ns from \"./ns\";\n",
        "class Plain {}\n",
        "class FromNamed extends Base {}\n",
        "class FromAlias extends Alias {}\n",
        "class FromDefault extends Owl {}\n",
        "class FromNamespace extends ns.Thing {}\n",
        "class FromLocal extends Plain {}\n",
    );
    assert_eq!(super_refs(source), [
        "Plain -> none",
        "FromNamed -> named Base from @web/base",
        "FromAlias -> named Hook from ./hooks",
        "FromDefault -> default from @odoo/owl",
        "FromNamespace -> none",
        "FromLocal -> local Plain",
    ]);
}

/// A nested anonymous class is not a member of its enclosing class, so it must not
/// contribute that class's template.
#[test]
fn test_nested_anonymous_class_template_does_not_leak_outward() {
    let source = concat!(
        "class Counter extends Component {\n",
        "    static template = \"module_owl.Counter\";\n",
        "    make() { return class extends Component { static template = \"module_owl.Inner\"; }; }\n",
        "}\n",
    );
    let components = visit(source);
    assert_eq!(components.len(), 1);
    assert_eq!(components[0].class_name, "Counter");
    assert_eq!(components[0].template.as_ref().unwrap().t_name, "module_owl.Counter");
}

/// `unicorn/no-useless-spread` is not given on the copy of a live DOM collection iterated while the loop moves its items,
/// nor on the copy of an array the loop changes (the copy is needed: without it the loop skips items); it still is on
/// the copy of an array the loop does not change.
#[test]
fn test_copy_of_a_live_collection_is_not_useless() {
    let source = "/** @odoo-module **/\nexport function move(from, to, list) {\n    for (const node of [...from.childNodes]) {\n        to.append(node);\n    }\n    for (const cls of [...from.classList]) {\n        from.classList.remove(cls);\n    }\n    for (const item of [...list]) {\n        to.append(item);\n    }\n    for (const item of [...list]) {\n        list.splice(0, 1);\n    }\n    for (const element of [...elements]) {\n        to.append(element);\n    }\n}\nconst elements = [];\n";
    let parsed = parse_js(source, "/mod/static/src/move.js", &JsLint::default());
    let lines: Vec<usize> = parsed.lint_diagnostics.iter()
        .filter(|d| d.code.number.as_deref() == Some("no-useless-spread"))
        .filter_map(|d| d.labels.first().map(|l| source[..l.offset() as usize].matches('\n').count()))
        .collect();
    assert_eq!(lines, [8, 14], "only the copies of arrays the loop does not change (lines 9, 15; `elements` is a variable, not the live `form.elements`): not those of childNodes and classList, nor that of the array the loop splices");
}

/// `constructor-super` is not given on a derived constructor returning an object (legal without `super()`), and still
/// is on one that returns nothing.
#[test]
fn test_derived_constructor_returning_an_object_needs_no_super() {
    let source = "/** @odoo-module **/\nexport class Deferred extends Promise {\n    constructor() {\n        let resolve;\n        const prom = new Promise((res) => {\n            resolve = res;\n        });\n        return Object.assign(prom, { resolve });\n    }\n}\nexport class Broken extends Promise {\n    constructor() {\n        this.x = 1;\n    }\n}\n";
    let parsed = parse_js(source, "/mod/static/src/deferred.js", &JsLint::default());
    let lines: Vec<usize> = parsed.lint_diagnostics.iter()
        .filter(|d| d.code.number.as_deref() == Some("constructor-super"))
        .filter_map(|d| d.labels.first().map(|l| source[..l.offset() as usize].matches('\n').count()))
        .collect();
    assert_eq!(lines, [11], "only the constructor of Broken (line 12)");
}
