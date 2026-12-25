//! The type of `this.props` of an Owl 2 component (Odoo 17-19), from its `static props`.
//!
//! Owl 2 types `Component<Props = any>`, and nothing gives `Props` from the props description
//! (`static props = { name: String, count: { type: Number, optional: true } }`), so
//! `this.props.name` is `any`. The real file is handed to tsserver as it is (positions of
//! every feature are those of the client's buffer), so the type is not written into it: a
//! **props doc**, a `.d.ts` next to the file (`<stem>.__ols_props__.d.ts`, never on disk,
//! opened with its content), augments the file's module with an interface per exported
//! component, which merges with the class:
//!
//! ```ts
//! declare module "./greeting.js" {
//!     interface Greeting { props: OwlProps<typeof Greeting.props>; }
//! }
//! ```
//!
//! `record` of a field or widget shape (`standardFieldProps`, `standardWidgetProps`) is the `Record` of Odoo (`OwlRecord`).
//!
//! `OwlProps` maps the type tsserver infers for `static props` itself, so the doc names only the
//! classes: an edit of a prop needs no new doc, and a prop's definition is its key in
//! `static props` (the mapped type keeps the link to it). A prop whose type is not one of the
//! plain constructors (`Object`, a class, a union `[String, Number]`, `true`...) is `any`; every
//! other name is `any` too (an index signature: `"*": true`, `slots`, a prop the description
//! forgot). A prop with an `optional` key is optional.
//!
//! An array of names (`static props = ["name", "count?"]`) is a `string[]` for tsserver: the names are not in its type, so
//! the doc writes them out, as Owl reads them (`toSchema` of owl.js): each is `any`, `"count?"` is an optional `count`, of a
//! name written twice the last one counts, and `"*"` (any other prop is allowed) names nothing:
//!
//! ```ts
//!     interface Greeting { props: {
//!         name: any;
//!         count?: any;
//!     } & { [key: string]: any }; }
//! ```
//!
//! Such a doc changes with the names, and the definition of a prop is a place in the doc: [`real_place`] gives the string
//! of the array. An array with anything but strings (`...Parent.props`, a constant) types nothing: a part of the names
//! would hide those that the class inherits.
//!
//! The type is loose on purpose and only given where it cannot add a diagnostic: never with
//! `ts_check` (checkJs reports a subclass whose props differ from its base's, TS2415), nor in a
//! file under `// @ts-check`, nor while such a file is open (it may extend or use a class of another file); only to
//! an exported class (the augmentation names the export)
//! that extends something, whose `static props` is an object literal or an array of strings (not
//! a variable; or one assigned after the class, `Class.props = {...}`, the style of Odoo 17), which declares no `props` of its own, and whose JSDoc has no `@extends` /
//! `@augments` (the class types its props itself, e.g. `@extends {Component<Props>}`).
//!
//! The props doc of a file the client has open lives as long as the file (see
//! [`TsServerBridge::set_props_doc`]); the one of the component behind a template's virtual
//! doc is staged with it, transient. Owl 3 (Odoo 20) types its props itself (`useProps`):
//! nothing changes there.

use std::ops::Range;

use oxc::allocator::Allocator;
use oxc::ast::ast::{ArrayExpression, AssignmentTarget, Class, ClassElement, Declaration, Expression, Statement};
use oxc::parser::Parser;
use oxc::span::{GetSpan, SourceType};
use oxc::syntax::module_record::ExportExportName;
use ruff_source_file::PositionEncoding;

use crate::core::file_mgr::JS_PARSE_STACK_SIZE;
use crate::core::js_arch_builder::prop_name_of;
use crate::core::js_patches::quoted;
use crate::core::tsserver_bridge::{TsLocation, TsServerBridge};
use crate::features::owl_virtual::{byte_range_to_lsp_range, read_real_js, uses_owl2};
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet};

/// Filename suffix of a props doc (`<stem>.__ols_props__.d.ts`).
pub(crate) const PROPS_DTS_SUFFIX: &str = ".__ols_props__.d.ts";

/// The types the augmentations use, local to each props doc (a module: `export {}`).
const OWL_PROPS_TYPES: &str = "\
export {};
type OwlPropType<T> =
    T extends StringConstructor ? string :
    T extends NumberConstructor ? number :
    T extends BooleanConstructor ? boolean :
    T extends DateConstructor ? Date :
    T extends ArrayConstructor ? any[] :
    T extends FunctionConstructor ? (...args: any[]) => any :
    T extends { type: infer U } ? OwlPropType<U> :
    any;
type OwlOptionalKeys<S> = { [K in keyof S]: S[K] extends { optional: boolean } ? K : never }[keyof S];
type OwlRecord<S, F> = S extends { record: { type: ObjectConstructor }; readonly: { type: BooleanConstructor } } ? import(\"@web/views/fields/standard_field_props\").StandardFieldProps[\"record\"] : F;
type OwlPropOf<S, P extends keyof S> = P extends \"record\" ? OwlRecord<S, OwlPropType<S[P]>> : OwlPropType<S[P]>;
type OwlRequiredProps<S, K extends keyof S> = { [P in K]: OwlPropOf<S, P> };
type OwlOptionalProps<S, K extends keyof S> = { [P in K]?: OwlPropOf<S, P> };
type OwlProps<S> = OwlRequiredProps<S, Exclude<keyof S, OwlOptionalKeys<S> | \"*\">>
    & OwlOptionalProps<S, Exclude<OwlOptionalKeys<S>, \"*\">>
    & { [key: string]: any };
";

/// The names [`OWL_PROPS_TYPES`] declares.
const OWL_PROPS_TYPE_NAMES: [&str; 7] = ["OwlPropType", "OwlOptionalKeys", "OwlRequiredProps", "OwlOptionalProps", "OwlProps", "OwlRecord", "OwlPropOf"];

/// Whether a path is a props doc.
pub(crate) fn is_props_doc_path(path: &str) -> bool {
    path.ends_with(PROPS_DTS_SUFFIX)
}

/// Path of the props doc of a real `.js` (`<stem>.__ols_props__.d.ts`), a sibling of it.
pub(crate) fn props_doc_path(js_path: &str) -> String {
    let stem = js_path.strip_suffix(".js").unwrap_or(js_path);
    format!("{stem}{PROPS_DTS_SUFFIX}")
}

/// A class that gets the type of its props.
struct TypedClass {
    name: String,
    props: TypedProps,
}

enum TypedProps {
    /// An object literal: tsserver infers its type.
    Object,
    /// An array of names.
    Listed(Vec<ListedProp>),
}

/// A prop that an array names (`"count?"`).
struct ListedProp {
    name: String,
    optional: bool,
    /// The name in the source, without the quotes and the `?`.
    range: Range<usize>,
}

/// The line of each prop of an array in the props doc, with the place of its name in the source.
type PropPlaces = Vec<(u32, Range<usize>)>;

/// The props doc of `js_path` whose source is `source`: `Some(None)` if no class of it gets the
/// type, `None` if `source` does not parse (an edit in progress: the doc sent stays).
pub(crate) fn props_doc(js_path: &str, source: &str) -> Option<Option<String>> {
    if source.contains("@ts-check") {
        return Some(None);
    }
    Some(write_doc(js_path, &typed_classes(source)?).map(|(doc, _)| doc))
}

/// The text of the props doc of `js_path` for `classes`, with the places of the props in it; `None` without a class.
fn write_doc(js_path: &str, classes: &[TypedClass]) -> Option<(String, PropPlaces)> {
    if classes.is_empty() {
        return None;
    }
    let file_name = js_path.rsplit(['/', '\\']).next().unwrap_or(js_path);
    // A JSON string is a valid TS string literal (quotes and backslashes escaped).
    let specifier = serde_json::to_string(&format!("./{file_name}")).ok()?;
    let mut doc = format!("// odoo-ls: `this.props` of the Owl components of {specifier}, from their `static props`.\n{OWL_PROPS_TYPES}declare module {specifier} {{\n");
    let mut places = vec![];
    for TypedClass { name: class, props } in classes {
        let TypedProps::Listed(props) = props else {
            doc.push_str(&format!("    interface {class} {{ props: OwlProps<typeof {class}.props>; }}\n"));
            continue;
        };
        doc.push_str(&format!("    interface {class} {{ props: {{\n"));
        let first_line = doc.matches('\n').count();
        for (index, prop) in props.iter().enumerate() {
            places.push(((first_line + index) as u32, prop.range.clone()));
            // a name in quotes would be shown with them
            doc.push_str(&format!("        {}{}: any;\n", quoted(&prop.name), if prop.optional { "?" } else { "" }));
        }
        doc.push_str("    } & { [key: string]: any }; }\n");
    }
    doc.push_str("}\n");
    Some((doc, places))
}

/// The place in the real file of a place of its props doc: a prop of an array is the string that names it. `None` for the
/// rest of the doc (`props` itself, the index signature), which is in no real file.
pub(crate) fn real_place(session: &SessionInfo, loc: &TsLocation) -> Option<TsLocation> {
    let js_path = format!("{}.js", loc.0.strip_suffix(PROPS_DTS_SUFFIX)?);
    let source = read_real_js(session, &js_path)?;
    let (_, places) = write_doc(&js_path, &typed_classes(&source)?)?;
    let (_, range) = places.into_iter().find(|(line, _)| *line == loc.1)?;
    let range = byte_range_to_lsp_range(&source, range, PositionEncoding::Utf16);
    Some((js_path, range.start.line, range.start.character, range.end.line, range.end.character))
}

/// The top-level classes of `source` that get the type of their props (see the
/// module doc), in source order; `None` if `source` does not parse.
fn typed_classes(source: &str) -> Option<Vec<TypedClass>> {
    // The parse recurses: run it on a stack as large as the JS parse's (see `file_mgr::parse_js`).
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(JS_PARSE_STACK_SIZE)
            .spawn_scoped(scope, || typed_classes_inner(source))
            .ok()
            .and_then(|handle| handle.join().ok())
            .flatten()
    })
}

fn typed_classes_inner(source: &str) -> Option<Vec<TypedClass>> {
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, SourceType::mjs()).parse();
    if ret.diagnostics.has_errors() {
        return None;
    }
    // The locals exported under their own name (`export class A`, `class A ... export { A }`).
    let exported: HashSet<&str> = ret.module_record.local_export_entries.iter()
        .filter_map(|entry| {
            let local = entry.local_name.name()?;
            match &entry.export_name {
                ExportExportName::Name(name) if name.name.as_str() == local.as_str() => Some(local.as_str()),
                _ => None,
            }
        })
        .collect();
    let assigned = assigned_props(&ret.program.body);
    let mut classes = vec![];
    let mut previous_end = 0;
    for statement in ret.program.body.iter() {
        let class = match statement {
            Statement::ClassDeclaration(class) => Some(class),
            Statement::ExportDeclaration(export) => match &export.declaration {
                Declaration::ClassDeclaration(class) => Some(class),
                _ => None,
            },
            _ => None,
        };
        let span = statement.span();
        // The comments between the previous statement and this one: the class's JSDoc.
        let leading = source.get(previous_end as usize..span.start as usize).unwrap_or_default();
        previous_end = span.end;
        let Some(class) = class else { continue };
        let Some(name) = class.id.as_ref().map(|id| id.name.as_str()) else { continue };
        if exported.contains(name)
            // In the augmentation, a class of a helper's name would hide the helper.
            && !OWL_PROPS_TYPE_NAMES.contains(&name)
            && !leading.contains("@extends") && !leading.contains("@augments")
            && let Some(props) = typed_props(class, source, assigned.get(name).map_or(&[], Vec::as_slice))
        {
            classes.push(TypedClass { name: name.to_string(), props });
        }
    }
    Some(classes)
}

/// The values of the top-level `Name.props = ...`, by name, in source order.
fn assigned_props<'a>(body: &'a [Statement<'a>]) -> HashMap<&'a str, Vec<&'a Expression<'a>>> {
    let mut values: HashMap<&str, Vec<&Expression>> = HashMap::default();
    for statement in body {
        let Statement::ExpressionStatement(statement) = statement else { continue };
        let Expression::AssignmentExpression(assignment) = &statement.expression else { continue };
        let AssignmentTarget::StaticMemberExpression(member) = &assignment.left else { continue };
        let Expression::Identifier(object) = &member.object else { continue };
        if member.property.name == "props" {
            values.entry(object.name.as_str()).or_default().push(&assignment.right);
        }
    }
    values
}

/// The props of `class`, if it extends something, has a `static props` that is an object literal or an array of names (or, without a
/// `static props` of its own, one of the values `assigned` to `Class.props` after it), and declares no `props` of its own (a field, an
/// accessor, a method or a `this.props =`).
fn typed_props(class: &Class, source: &str, assigned: &[&Expression]) -> Option<TypedProps> {
    class.heritage.as_ref()?;
    let mut own = None;
    for element in class.body.body.iter() {
        let is_props = element.property_key().is_some_and(|key| key.is_specific_static_name("props"));
        if !is_props {
            continue;
        }
        match element {
            ClassElement::PropertyDefinition(prop) if prop.r#static => own = Some(prop.value.as_ref()),
            _ if element.r#static() => {}
            _ => return None,
        }
    }
    let body = source.get(class.span.start as usize..class.span.end as usize).unwrap_or_default();
    if body.contains("this.props =") || body.contains("this.props=") {
        return None;
    }
    let is_object = |value: &&Expression| matches!(value, Expression::ObjectExpression(_));
    let value = match own {
        Some(value) => value?,
        None => assigned.iter().copied().find(is_object).or(assigned.first().copied())?,
    };
    match value {
        // its own `static props` is what `typeof Class.props` is: an assignment after it changes nothing
        Expression::ObjectExpression(_) => Some(TypedProps::Object),
        // the names are read here, not by tsserver: only those that no other value replaces
        Expression::ArrayExpression(array) if assigned.len() == usize::from(own.is_none()) => listed_props(array, source).map(TypedProps::Listed),
        _ => None,
    }
}

/// The props that an array names, `None` if an element is no string (see the module doc).
fn listed_props(array: &ArrayExpression, source: &str) -> Option<Vec<ListedProp>> {
    let mut props: Vec<ListedProp> = vec![];
    for element in &array.elements {
        let value @ Expression::StringLiteral(literal) = element.as_expression()? else { return None };
        // `"*"`
        let Some((name, range)) = prop_name_of(value) else { continue };
        let range = range.start().to_usize()..range.end().to_usize();
        // an escape: the name is not in the source as it is
        if source.get(range.clone()) != Some(name.as_str()) {
            return None;
        }
        // two members of one name would be an error in the doc
        props.retain(|prop| prop.name != name.as_str());
        props.push(ListedProp { name: name.to_string(), optional: literal.value.as_str()?.ends_with('?'), range });
    }
    Some(props)
}

/// Whether the props of the components of `js_path` are typed in this session, Owl 2 aside:
/// tsserver runs without `ts_check`, the file is a real `.js`.
fn props_typing(session: &SessionInfo, js_path: &str) -> bool {
    session.sync_odoo.tsserver_bridge.as_ref().is_some_and(|bridge| !bridge.ts_check())
        && js_path.ends_with(".js")
        && !crate::features::owl_virtual::is_owl_artifact_path(js_path)
}

/// A file the client opens: send its props doc (or track it, if it types nothing yet), before
/// the file itself, so the project rebuild of its opening carries the doc.
pub(crate) fn open_props_doc(session: &mut SessionInfo, js_path: &str, source: &str) {
    set_ts_check(session, js_path, source.contains("@ts-check"));
    if !props_typing(session, js_path) || !uses_owl2(session) {
        return;
    }
    let doc = if has_ts_check_files(session) { None } else { props_doc(js_path, source).flatten() };
    if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
        bridge.set_props_doc(js_path, &props_doc_path(js_path), doc.as_deref());
    }
}

/// An open file changed: refresh its props doc, if it has one (see [`open_props_doc`]).
pub(crate) fn refresh_props_doc(session: &mut SessionInfo, js_path: &str) {
    if let Some(source) = read_real_js(session, js_path) {
        set_ts_check(session, js_path, source.contains("@ts-check"));
    }
    send_props_doc(session, js_path);
}

/// A file the client closes: it is under `// @ts-check` no more (see [`open_props_doc`]).
pub(crate) fn close_props_doc(session: &mut SessionInfo, js_path: &str) {
    set_ts_check(session, js_path, false);
}

fn has_ts_check_files(session: &SessionInfo) -> bool {
    session.sync_odoo.tsserver_bridge.as_ref().is_some_and(|bridge| bridge.has_ts_check_files())
}

/// The first file under `// @ts-check` opens, or the last one closes: the props docs of the open files are emptied, or
/// sent again.
fn set_ts_check(session: &mut SessionInfo, js_path: &str, is_checked: bool) {
    let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() else { return };
    for path in bridge.set_ts_check(js_path, is_checked) {
        send_props_doc(session, &path);
    }
    // `env` is typed only while no file is checked (see `js_declarations`)
    crate::core::js_declarations::sync_declarations(session);
}

/// Send the props doc of an open file as it is now, if it has one (see [`open_props_doc`]).
fn send_props_doc(session: &mut SessionInfo, js_path: &str) {
    if !session.sync_odoo.tsserver_bridge.as_ref().is_some_and(|bridge| bridge.has_props_doc(js_path)) {
        return;
    }
    let Some(source) = read_real_js(session, js_path) else { return };
    let doc = if has_ts_check_files(session) { None } else {
        let Some(doc) = props_doc(js_path, &source) else { return };
        doc
    };
    if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
        bridge.set_props_doc(js_path, &props_doc_path(js_path), doc.as_deref());
        bridge.commit_staged_roots();
    }
}

/// The props doc of the component file behind a template's virtual doc, `(path, content)`, if
/// its props are typed (see [`props_typing`]; the caller checked Owl 2); staged with the virtual doc.
pub(crate) fn props_doc_for_component(session: &SessionInfo, js_path: &str, source: &str) -> Option<(String, String)> {
    if !props_typing(session, js_path) || has_ts_check_files(session) {
        return None;
    }
    Some((props_doc_path(js_path), props_doc(js_path, source).flatten()?))
}

/// Stage a component's props doc (see [`props_doc_for_component`]) as a transient root.
pub(crate) fn stage_props_doc(bridge: &mut TsServerBridge, props_doc: &Option<(String, String)>) {
    if let Some((path, content)) = props_doc {
        bridge.stage_props_doc(path, content);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_classes_are_the_exported_components_with_literal_props() {
        let source = r#"
import { Component } from "@odoo/owl";
export class Literal extends Component {
    static props = { name: String, count: { type: Number, optional: true } };
}
class ExportedLater extends Component {
    static props = { "*": true };
}
export { ExportedLater };
class Hidden extends Component {
    static props = { name: String };
}
export class ArrayForm extends Component {
    static props = ["name"];
}
export class Variable extends Component {
    static props = Literal.props;
}
export class NoProps extends Component {}
export class NoBase {
    static props = { name: String };
}
export class OwnField extends Component {
    static props = { name: String };
    props = {};
}
export class Assigned extends Component {
    static props = { name: String };
    setup() { this.props = {}; }
}
/** @extends {Component<{ name: string }>} */
export class Typed extends Component {
    static props = { name: String };
}
export class Spread extends Literal {
    static props = { ...Literal.props, other: Boolean };
}
class Renamed extends Component {
    static props = { name: String };
}
export { Renamed as Other };
export class After extends Component {}
After.props = { name: String };
export class AfterArray extends Component {}
AfterArray.props = ["name"];
export class StaticArrayThenAssigned extends Component {
    static props = ["name"];
}
StaticArrayThenAssigned.props = { name: String };
export class StaticLiteralThenAssigned extends Component {
    static props = { name: String };
}
StaticLiteralThenAssigned.props = { name: String, more: Number };
export class AfterOwn extends Component {
    props = {};
}
AfterOwn.props = { name: String };
const holder = {};
holder.props = { name: String };
"#;
        let typed = typed_classes(source).unwrap();
        let names = |listed: bool| typed.iter().filter(|class| matches!(class.props, TypedProps::Listed(_)) == listed).map(|class| class.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names(false), vec!["Literal", "ExportedLater", "Spread", "After", "StaticLiteralThenAssigned"]);
        assert_eq!(names(true), vec!["ArrayForm", "AfterArray"]);
    }

    /// The props doc of a file with the exported component `A` whose `static props` is `value`, from its interfaces on.
    fn interfaces(value: &str) -> Option<String> {
        let source = format!("export class A extends Component {{\n    static props = {value};\n}}\n");
        let doc = props_doc("/x/a.js", &source).expect("it parses")?;
        Some(doc.split_once("declare module \"./a.js\" {\n").expect("the module").1.to_string())
    }

    #[test]
    fn an_array_of_names_is_written_out() {
        let listed = |members: &str| Some(format!("    interface A {{ props: {{\n{members}    }} & {{ [key: string]: any }}; }}\n}}\n"));
        assert_eq!(interfaces("[\"name\", 'count?']"), listed("        name: any;\n        count?: any;\n"));
        // any other prop: allowed by `"*"`, forbidden by an empty array; no name either way
        assert_eq!(interfaces("[\"name\", \"*\"]"), listed("        name: any;\n"));
        assert_eq!(interfaces("[\"*\"]"), listed(""));
        assert_eq!(interfaces("[\"*?\", \"\", \"?\"]"), listed(""));
        assert_eq!(interfaces("[]"), listed(""));
        // the last one counts, as in Owl
        assert_eq!(interfaces("[\"a\", \"b\", \"a?\"]"), listed("        b: any;\n        a?: any;\n"));
        assert_eq!(interfaces("[\"a?\", \"a\"]"), listed("        a: any;\n"));
        // Owl cuts one `?`; what is no identifier is quoted
        assert_eq!(interfaces("[\"a??\", \"data-x\", 'say\"']"), listed("        \"a?\"?: any;\n        \"data-x\": any;\n        \"say\\\"\": any;\n"));
    }

    #[test]
    fn an_array_with_more_than_strings_types_nothing() {
        for value in ["[...B.props, \"x\"]", "[NAME, \"x\"]", "[1, \"x\"]", "[\"a\", , \"b\"]", "[`a`]", "[f()]", "[c ? \"a\" : \"b\"]", "[\"\\x61\"]", "NAMES", "[\"a\"].concat(NAMES)"] {
            assert_eq!(interfaces(value), None, "{value}");
        }
    }

    #[test]
    fn an_array_that_is_replaced_types_nothing() {
        let class = |props: &str, after: &str| typed_classes(&format!("export class A extends B {{ {props} }}\n{after}")).unwrap().len();
        assert_eq!(class("static props = [\"a\"];", ""), 1);
        assert_eq!(class("", "A.props = [\"a\"];"), 1);
        assert_eq!(class("static props = [\"a\"];", "A.props = [\"b\"];"), 0);
        assert_eq!(class("static props = [\"a\"];", "A.props = [...A.props, \"b\"];"), 0);
        assert_eq!(class("static props = [\"a\"];", "A.props = NAMES;"), 0);
        assert_eq!(class("", "A.props = [\"a\"];\nA.props = [\"b\"];"), 0);
        // the restrictions of the object form
        assert_eq!(class("static props = [\"a\"]; props = {};", ""), 0);
        assert_eq!(class("static props = [\"a\"]; setup() { this.props = {}; }", ""), 0);
        assert_eq!(typed_classes("export class A { static props = [\"a\"]; }").unwrap().len(), 0);
        assert_eq!(typed_classes("class A extends B { static props = [\"a\"]; }").unwrap().len(), 0);
        assert_eq!(typed_classes("/** @extends {B<P>} */\nexport class A extends B { static props = [\"a\"]; }").unwrap().len(), 0);
        assert_eq!(props_doc("/x/a.js", "// @ts-check\nexport class A extends B { static props = [\"a\"]; }"), Some(None));
    }

    #[test]
    fn each_line_of_a_listed_prop_has_its_string() {
        let source = "export class O extends B { static props = { a: String }; }\nexport class A extends B { static props = [\"a\", \"é?\"]; }\nexport class Z extends B {}\nZ.props = [\"a\"];\n";
        let (doc, places) = write_doc("/x/a.js", &typed_classes(source).unwrap()).unwrap();
        let lines: Vec<&str> = doc.lines().collect();
        let found: Vec<(&str, &str, usize)> = places.iter().map(|(line, range)| (lines[*line as usize].trim(), &source[range.clone()], range.start)).collect();
        assert_eq!(found, vec![
            ("a: any;", "a", source.find("\"a\"").unwrap() + 1),
            ("é?: any;", "é", source.find("é").unwrap()),
            ("a: any;", "a", source.rfind("\"a\"").unwrap() + 1),
        ]);
    }

    #[test]
    fn props_doc_augments_the_module_of_the_file() {
        let source = "import { Component } from \"@odoo/owl\";\nexport class A extends Component {\n    static props = { a: String };\n}\n";
        let doc = props_doc("/x/static/src/a.js", source).flatten().expect("A types its props");
        assert!(doc.contains("declare module \"./a.js\" {\n    interface A { props: OwlProps<typeof A.props>; }\n}\n"), "{doc}");
        assert_eq!(props_doc_path("/x/static/src/a.js"), "/x/static/src/a.__ols_props__.d.ts");
        assert!(is_props_doc_path(&props_doc_path("/x/a.js")));
        // Nothing to type, a file under `@ts-check`: no doc. A file that does not parse: unknown.
        assert_eq!(props_doc("/x/b.js", "export class B {}\n"), Some(None));
        assert_eq!(props_doc("/x/a.js", &format!("// @ts-check\n{source}")), Some(None));
        assert_eq!(props_doc("/x/a.js", &format!("{source}\nexport class {{")), None);
    }
}
