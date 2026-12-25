use crate::utils::HashMap;

use oxc::ast::ast::{ArrowFunctionExpression, AssignmentTarget, BindingPattern, Class, ClassElement, Declaration, ExportDefaultDeclarationKind, Expression, Function, FunctionType, MethodDefinition, MethodDefinitionKind, ObjectProperty, ObjectPropertyKind, Program, PropertyKey, Statement, VariableDeclarator};
use crate::Sy;
use crate::constants::OYarn;
use lsp_types::SymbolKind;
use oxc::ast_visit::{Visit, walk};
use oxc::span::{GetSpan, Span};
use oxc::syntax::scope::ScopeFlags;
use ruff_text_size::{TextRange, TextSize};

/// How an OWL component class is exported from its module — decides how the OWL virtual
/// doc can name it. Computed from the module's export entries (not the class-declaration
/// prefix, which misses `class Foo {}` … `export { Foo };`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JsExportKind {
    /// Exported under its own name ⇒ `import { Foo } from "./stem"`.
    Named,
    /// The module's default export ⇒ `import Foo from "./stem"`.
    Default,
    /// Not exported, or exported under a different name ⇒ the doc needs a shim. The safe
    /// default: a needless shim only costs a copy, a wrong import silently makes `@this` `any`.
    None,
}

/// Named import: `import { cat } from "wild"` (cat is one of the named exports of wild)
/// Default import: `import tiger from "zoo"` (binds the name tiger to the default export of zoo)
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum JsImportKind {
    Named(String),
    Default,
}

/// For `import { cat as tiger } from "@mod/file"`:
/// - specifier: "@mod/file"
/// - kind: JsImportKind::Named("cat")
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImportSource {
    pub specifier: String,
    pub kind: JsImportKind,
}

#[derive(Debug, Clone)]
pub enum SuperClassRef {
    Local(String), //same file
    Imported(ImportSource)
}

/// A byte span (surrounding quotes excluded) plus the template name string value found in a
/// `static template = "..."` assignment. `range` is in **byte offsets** over the JS source;
/// consumers turn it into an LSP range with the encoding-aware
/// [`FileInfo::text_range_to_range`](crate::core::file_mgr::FileInfo::text_range_to_range).
#[derive(Debug, Clone)]
pub struct JsTemplateRef {
    /// Byte range of the xml_id string content (surrounding quotes excluded).
    pub range: TextRange,
    /// The template name string value (e.g. `"sale.form_view"`).
    pub t_name: String,
}

#[derive(Debug, Clone)]
pub struct ComponentDescriptor {
    pub class_name: String,
    pub file_path: String,
    /// Byte offset of the class-name identifier — the go-to-definition target when
    /// navigating from a template back to its component.
    pub class_name_byte: u32,
    /// The class this one `extends`
    pub super_class: Option<SuperClassRef>,
    /// How this class is exported — direct import vs shim for the OWL virtual doc.
    pub export_kind: JsExportKind,
    pub template: Option<JsTemplateRef>,
    /// The names of the props that TypeScript cannot read, with the range of the name in the string that declares it (quotes and
    /// a trailing `?` excluded): `static props = ["a", "b?"]` (Owl 2), `useProps(["a", "b?"])` and `useProps.static("a", ...)`
    /// (Owl 3). Empty for the other forms: TypeScript reads their keys.
    pub prop_names: Vec<(OYarn, TextRange)>,
    /// The strings that the static fields of the class hold (`static rowsTemplate = "m.Rows"`, and the values of an object such as
    /// `static subTemplates = {...}`), except `template`: the class renders the template of that name by a call, if one is called
    /// so. Compared with the name of a template when it is asked for.
    pub static_templates: Vec<String>,
    /// The map `components` of the class: what the references of a class need (docs/work/js-impl/DESIGN-D.md, step 7)
    pub component_map: ComponentMap,
}

/// The entries of the map `components` of a class, as the module writes them: `static components = {...}`, `X.components = {...}`,
/// `Object.assign(X.components, {...})`, `patch(X, { components: {...} })`.
#[derive(Debug, Clone, Default)]
pub struct ComponentMap {
    /// The key (the tag), and the range of the value (`Child` of `Child`, `{ Alias: Renamed }` and `{ Child }`)
    pub entries: Vec<(OYarn, TextRange)>,
    /// The classes whose map is spread in: `UsesA` of `...UsesA.components`
    pub spreads: Vec<OYarn>,
    /// Where the spread classes that the file imports come from (the others are of the file itself)
    pub spread_imports: Vec<(OYarn, ImportSource)>,
    /// Whether the class has a map of its own (a `static components` or `X.components =`), else it reads the one it inherits
    pub own: bool,
}

/// A map `components` that a file gives to a class it imports (`patch(Imported, { components: {...} })`):
/// where the class comes from, and the map; the ranges are in the file that writes it.
#[derive(Debug, Clone)]
pub struct ForeignMap {
    pub source: ImportSource,
    pub map: ComponentMap,
}

/// The maps of [`assigned_component_maps`] whose class is not one of the file but an import of it.
pub fn foreign_component_maps(program: &Program<'_>, import_bindings: &HashMap<String, ImportSource>) -> Vec<ForeignMap> {
    let top_level = top_level_classes(program);
    assigned_component_maps(program)
        .into_iter()
        .filter(|(class, _)| !top_level.iter().any(|(name, _)| name == class))
        .filter_map(|(class, map)| Some(ForeignMap { source: import_bindings.get(&class)?.clone(), map }))
        .collect()
}

impl ComponentMap {
    /// Read the properties of an object literal into the map.
    fn add_object(&mut self, object: &oxc::ast::ast::ObjectExpression) {
        for property in object.properties.iter() {
            match property {
                ObjectPropertyKind::ObjectProperty(property) => {
                    if let Some(key) = get_key_name(&property.key) {
                        self.entries.push((Sy!(key), span_to_range(property.value.span())));
                    }
                }
                ObjectPropertyKind::SpreadProperty(spread) => {
                    if let Expression::StaticMemberExpression(member) = &spread.argument
                        && member.property.name == "components"
                        && let Expression::Identifier(object) = &member.object
                    {
                        self.spreads.push(Sy!(object.name.to_string()));
                    }
                }
            }
        }
    }
}

/// A named declaration worth offering in workspace symbols: a class, a top-level function or a
/// class member. `range` is the **byte range of the declared name** (not of the whole
/// declaration); consumers turn it into an LSP range with the encoding-aware
/// [`FileInfo::text_range_to_range`](crate::core::file_mgr::FileInfo::text_range_to_range).
///
/// Variables are deliberately absent — the Python walk skips them too, and they drown the
/// picker. A top-level `const` bound to a function or a class expression is not a variable in
/// that sense and IS collected.
#[derive(Debug, Clone)]
pub struct JsDeclaration {
    pub name: OYarn,
    pub kind: SymbolKind,
    /// Byte range of the declared name.
    pub range: TextRange,
    /// Name of the enclosing class, if any.
    pub container: Option<OYarn>,
}

pub fn span_to_range(span: Span) -> TextRange {
    TextRange::new(TextSize::new(span.start), TextSize::new(span.end))
}

fn get_key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(ident) => Some(ident.name.to_string()),
        PropertyKey::StringLiteral(lit) => lit.value.as_str().map(str::to_string),
        _ => None,
    }
}

/// Walks an OXC AST and collects every [`ComponentDescriptor`] per named class,
/// and every [`JsDecl`].
///
/// Detected patterns:
/// - `static template = "module.name"` (class property definition)
struct JSArchBuilderVisitor<'e> {
    file_path: String,
    pub descriptors: Vec<ComponentDescriptor>,
    /// Local class name → how the module exports it. Missing ⇒ [`JsExportKind::None`].
    exports: &'e HashMap<String, JsExportKind>,
    pub decls: Vec<JsDeclaration>,
    /// Enclosing class names, for [`JsDecl::container`]. Distinct from `class_stack`: it also
    /// carries the binding name of an anonymous `const X = class {…}`.
    container_stack: Vec<OYarn>,
    /// How many function/arrow bodies enclose the node being visited. Only 0 is module scope.
    fn_depth: usize,
    /// local name -> imported(name + source)
    import_bindings: &'e HashMap<String, ImportSource>,
    /// The templates the file registers at run time: the keys of a `templates: {...}` object
    /// (the option of Odoo's test helpers that mount a component, `mountWithCleanup(C, { templates })`).
    pub inline_templates: Vec<String>,
}

impl<'e> JSArchBuilderVisitor<'e> {
    fn new(file_path: String, exports: &'e HashMap<String, JsExportKind>, import_bindings: &'e HashMap<String, ImportSource>) -> Self {
        Self {
            file_path,
            descriptors: vec![],
            exports,
            decls: vec![],
            container_stack: vec![],
            fn_depth: 0,
            import_bindings,
            inline_templates: vec![],
        }
    }

    fn push_decl(&mut self, name: OYarn, kind: SymbolKind, span: Span) {
        let container = self.container_stack.last().cloned();
        self.decls.push(JsDeclaration { name, kind, range: span_to_range(span), container });
    }

    fn super_class(&self, class: &Class) -> Option<SuperClassRef> {
        let Some(Expression::Identifier(id)) = class.heritage.as_ref().map(|h| &h.expression) else {
            return None
        };
        let local_name = id.name.to_string();
        // Simple heuristics:
        // if we find an import for local_name, we assume it's the imported one (shadowing not handled).
        // If we don't find an import, super class is in the same file (local).
        let class_ref = match self.import_bindings.get(&local_name) {
            None => SuperClassRef::Local(local_name),
            Some(imported) => SuperClassRef::Imported(imported.clone())
        };
        Some(class_ref)
    }
}

impl<'a, 'e> Visit<'a> for JSArchBuilderVisitor<'e> {
    fn visit_object_property(&mut self, it: &ObjectProperty<'a>) {
        if get_key_name(&it.key).as_deref() == Some("templates")
            && let Expression::ObjectExpression(object) = &it.value
        {
            for property in object.properties.iter() {
                if let ObjectPropertyKind::ObjectProperty(property) = property
                    && let Some(name) = get_key_name(&property.key)
                {
                    self.inline_templates.push(name);
                }
            }
        }
        walk::walk_object_property(self, it);
    }

    fn visit_class(&mut self, it: &Class<'a>) {
        // Anonymous classes carry no usable identity (nothing can reference them by name).
        if let Some(id) = it.id.as_ref() {
            let name = id.name.to_string();
            let export_kind = self.exports.get(name.as_str()).copied().unwrap_or(JsExportKind::None);
            // Declared before the class becomes the container, so it is not its own container.
            let interned = Sy!(name.clone());
            self.push_decl(interned.clone(), SymbolKind::CLASS, id.span);
            self.container_stack.push(interned);
            self.descriptors.push(ComponentDescriptor {
                class_name: name,
                file_path: self.file_path.clone(),
                class_name_byte: id.span.start,
                super_class: self.super_class(it),
                template: class_template(it),
                export_kind,
                prop_names: class_prop_names(it),
                static_templates: class_static_templates(it),
                component_map: class_component_map(it),
            });
        }
        walk::walk_class(self, it);
        if it.id.is_some() {
            self.container_stack.pop();
        }
    }

    /// Class members. A getter/setter is reported as a property: it reads as one at the call
    /// site, which is how someone searching for it thinks of it.
    fn visit_method_definition(&mut self, it: &MethodDefinition<'a>) {
        // `constructor` is the same name in every class — pure noise in a name search.
        if it.kind != MethodDefinitionKind::Constructor && let Some(name) = get_key_name(&it.key) {
            let kind = match it.kind {
                MethodDefinitionKind::Get | MethodDefinitionKind::Set => SymbolKind::PROPERTY,
                _ => SymbolKind::METHOD,
            };
            self.push_decl(Sy!(name), kind, it.key.span());
        }
        walk::walk_method_definition(self, it);
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        // Function *expressions* are reached through their binding (a declarator, a method, an
        // object property), so only declarations are named here.
        if it.r#type == FunctionType::FunctionDeclaration && let Some(id) = it.id.as_ref() {
            self.push_decl(Sy!(id.name.to_string()), SymbolKind::FUNCTION, id.span);
        }
        self.fn_depth += 1;
        walk::walk_function(self, it, flags);
        self.fn_depth -= 1;
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.fn_depth += 1;
        walk::walk_arrow_function_expression(self, it);
        self.fn_depth -= 1;
    }

    /// A module-scope `const` bound to a function or a class expression — Odoo declares much of
    /// its API this way (`export const patch = (obj) => {…}`). Anything else bound to a `const`
    /// is data, and stays out. Nested bindings (a helper closure inside a method) are skipped:
    /// that is the noise this gate exists for.
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        let mut pushed_container = false;
        if self.fn_depth == 0 && let BindingPattern::BindingIdentifier(id) = &it.id {
            match &it.init {
                // A named class expression is reported by `visit_class` under its own name.
                Some(Expression::ClassExpression(class)) if class.id.is_none() => {
                    let interned = Sy!(id.name.to_string());
                    self.push_decl(interned.clone(), SymbolKind::CLASS, id.span);
                    self.container_stack.push(interned);
                    pushed_container = true;
                }
                Some(Expression::ArrowFunctionExpression(_)) | Some(Expression::FunctionExpression(_)) => {
                    self.push_decl(Sy!(id.name.to_string()), SymbolKind::FUNCTION, id.span);
                }
                _ => {}
            }
        }
        walk::walk_variable_declarator(self, it);
        if pushed_container {
            self.container_stack.pop();
        }
    }
}

/// The template name written by `value` (a string literal, or a template literal without substitution)
/// and the byte range of its content, quotes excluded.
fn template_name(value: &Expression) -> Option<JsTemplateRef> {
    let (span, t_name) = match value {
        Expression::StringLiteral(lit) => (lit.span, lit.value.display().to_string()),
        Expression::TemplateLiteral(lit) if lit.expressions.is_empty() && lit.quasis.len() == 1 => {
            let quasi = &lit.quasis[0];
            (lit.span, quasi.value.cooked.as_ref().map_or_else(|| quasi.value.raw.to_string(), |cooked| cooked.display().to_string()))
        }
        _ => return None,
    };
    Some(JsTemplateRef {
        range: TextRange::new(TextSize::new(span.start + 1), TextSize::new(span.end.saturating_sub(1))),
        t_name,
    })
}

/// The map of the `static components` of `class`.
fn class_component_map(class: &Class) -> ComponentMap {
    let mut map = ComponentMap::default();
    for element in &class.body.body {
        if let ClassElement::PropertyDefinition(prop) = element
            && prop.r#static
            && get_key_name(&prop.key).as_deref() == Some("components")
        {
            map.own = true;
            if let Some(Expression::ObjectExpression(object)) = &prop.value {
                map.add_object(object);
            }
        }
    }
    map
}

/// The top-level statements that give a class a map: `X.components = {...}`, `Object.assign(X.components, {...})` and
/// `patch(X, { components: {...} })`; the name of the class and the map.
fn assigned_component_maps(program: &Program<'_>) -> Vec<(String, ComponentMap)> {
    let is_components_of = |expression: &Expression| -> Option<String> {
        let Expression::StaticMemberExpression(member) = expression else { return None };
        let Expression::Identifier(object) = &member.object else { return None };
        (member.property.name == "components").then(|| object.name.to_string())
    };
    let mut found = vec![];
    for statement in program.body.iter() {
        let Statement::ExpressionStatement(statement) = statement else { continue };
        match &statement.expression {
            Expression::AssignmentExpression(assignment) => {
                let AssignmentTarget::StaticMemberExpression(member) = &assignment.left else { continue };
                let Expression::Identifier(object) = &member.object else { continue };
                if member.property.name == "components" && let Expression::ObjectExpression(value) = &assignment.right {
                    let mut map = ComponentMap { own: true, ..Default::default() };
                    map.add_object(value);
                    found.push((object.name.to_string(), map));
                }
            }
            Expression::CallExpression(call) => {
                let args: Vec<&Expression> = call.arguments.iter().filter_map(|arg| arg.as_expression()).collect();
                match &call.callee {
                    Expression::StaticMemberExpression(callee)
                        if callee.property.name == "assign" && matches!(&callee.object, Expression::Identifier(object) if object.name == "Object") =>
                    {
                        let Some(class) = args.first().and_then(|target| is_components_of(target)) else { continue };
                        let mut map = ComponentMap::default();
                        for arg in &args[1..] {
                            if let Expression::ObjectExpression(object) = arg {
                                map.add_object(object);
                            }
                        }
                        found.push((class, map));
                    }
                    Expression::Identifier(callee) if callee.name == "patch" => {
                        let (Some(Expression::Identifier(class)), Some(Expression::ObjectExpression(patch))) = (args.first(), args.get(1)) else { continue };
                        for property in patch.properties.iter() {
                            if let ObjectPropertyKind::ObjectProperty(property) = property
                                && get_key_name(&property.key).as_deref() == Some("components")
                                && let Expression::ObjectExpression(object) = &property.value
                            {
                                let mut map = ComponentMap::default();
                                map.add_object(object);
                                found.push((class.name.to_string(), map));
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    found
}

/// The strings the static fields of `class` hold (see [`ComponentDescriptor::static_templates`]).
fn class_static_templates(class: &Class) -> Vec<String> {
    let mut found = vec![];
    for element in &class.body.body {
        let ClassElement::PropertyDefinition(prop) = element else { continue };
        if !prop.r#static || matches!(get_key_name(&prop.key).as_deref(), None | Some("template") | Some("props") | Some("components")) {
            continue;
        }
        match &prop.value {
            Some(Expression::ObjectExpression(object)) => {
                for property in object.properties.iter() {
                    if let ObjectPropertyKind::ObjectProperty(property) = property
                        && let Some(template) = template_name(&property.value)
                    {
                        found.push(template.t_name);
                    }
                }
            }
            Some(value) => found.extend(template_name(value).map(|template| template.t_name)),
            None => {}
        }
    }
    found
}

/// The name of a prop written as a string, `"label"` or `"size?"`: the name and the range of it between the quotes.
/// `"*"` is no name: it allows any other prop.
pub(crate) fn prop_name_of(value: &Expression) -> Option<(OYarn, TextRange)> {
    let Expression::StringLiteral(lit) = value else { return None };
    let text = lit.value.as_str()?;
    let name = text.strip_suffix('?').unwrap_or(text);
    if name.is_empty() || name == "*" {
        return None;
    }
    let start = lit.span.start + 1;
    Some((Sy!(name.to_string()), TextRange::new(TextSize::new(start), TextSize::new(start + name.len() as u32))))
}

/// The names of the array `["a", "b?"]`, if `value` is one.
fn prop_names_of_array(value: &Expression) -> Vec<(OYarn, TextRange)> {
    let Expression::ArrayExpression(array) = value else { return vec![] };
    array.elements.iter().filter_map(|element| element.as_expression().and_then(prop_name_of)).collect()
}

/// The props of a class that are named in strings (see [`ComponentDescriptor::prop_names`]).
fn class_prop_names(class: &Class) -> Vec<(OYarn, TextRange)> {
    struct Calls(Vec<(OYarn, TextRange)>);
    impl<'a> Visit<'a> for Calls {
        fn visit_call_expression(&mut self, it: &oxc::ast::ast::CallExpression<'a>) {
            match &it.callee {
                Expression::Identifier(callee) if callee.name == "useProps" => {
                    if let Some(first) = it.arguments.first().and_then(|arg| arg.as_expression()) {
                        self.0.extend(prop_names_of_array(first));
                    }
                }
                Expression::StaticMemberExpression(callee)
                    if callee.property.name == "static" && matches!(&callee.object, Expression::Identifier(object) if object.name == "useProps") =>
                {
                    if let Some(name) = it.arguments.first().and_then(|arg| arg.as_expression()).and_then(prop_name_of) {
                        self.0.push(name);
                    }
                }
                _ => {}
            }
            walk::walk_call_expression(self, it);
        }
        // a class inside has its own record
        fn visit_class(&mut self, _it: &Class<'a>) {}
    }
    let mut names = vec![];
    for element in &class.body.body {
        if let ClassElement::PropertyDefinition(prop) = element
            && prop.r#static
            && get_key_name(&prop.key).as_deref() == Some("props")
            && let Some(value) = &prop.value
        {
            names.extend(prop_names_of_array(value));
        }
    }
    let mut calls = Calls(vec![]);
    for element in &class.body.body {
        calls.visit_class_element(element);
    }
    names.extend(calls.0);
    names
}

/// The top-level `Class.props = ["a", "b?"]` statements (the style of Odoo 17): object name and names.
fn assigned_prop_names(program: &Program<'_>) -> Vec<(String, Vec<(OYarn, TextRange)>)> {
    let mut found = vec![];
    for statement in program.body.iter() {
        let Statement::ExpressionStatement(statement) = statement else { continue };
        let Expression::AssignmentExpression(assignment) = &statement.expression else { continue };
        let AssignmentTarget::StaticMemberExpression(member) = &assignment.left else { continue };
        let Expression::Identifier(object) = &member.object else { continue };
        if member.property.name == "props" {
            let names = prop_names_of_array(&assignment.right);
            if !names.is_empty() {
                found.push((object.name.to_string(), names));
            }
        }
    }
    found
}

/// Find `static template = "..."` (or with backticks) inside the class body.
fn class_template(class: &Class) -> Option<JsTemplateRef> {
    for element in &class.body.body {
        let ClassElement::PropertyDefinition(prop) = element else {
            continue;
        };
        if !prop.r#static || get_key_name(&prop.key).as_deref() != Some("template") {
            continue;
        }
        let Some(template) = prop.value.as_ref().and_then(template_name) else {
            continue;
        };
        return Some(template);
    }
    None
}

/// The classes declared at the top level of the module (`class A {}`, `export class A {}`, `export default class A {}`):
/// name and byte offset of the name.
fn top_level_classes<'a>(program: &Program<'a>) -> Vec<(&'a str, u32)> {
    let mut found = vec![];
    for statement in program.body.iter() {
        let class = match statement {
            Statement::ClassDeclaration(class) => Some(class),
            Statement::ExportDefaultDeclaration(export) => match &export.declaration {
                ExportDefaultDeclarationKind::ClassDeclaration(class) => Some(class),
                _ => None,
            },
            Statement::ExportDeclaration(export) => match &export.declaration {
                Declaration::ClassDeclaration(class) => Some(class),
                _ => None,
            },
            _ => None,
        };
        if let Some(id) = class.and_then(|class| class.id.as_ref()) {
            found.push((id.name.as_str(), id.span.start));
        }
    }
    found
}

/// The top-level `Class.template = "..."` statements (the style of Odoo 17): object name and template.
/// The caller keeps those whose object is a class of the file.
fn assigned_templates(program: &Program<'_>) -> Vec<(String, JsTemplateRef)> {
    let mut found = vec![];
    for statement in program.body.iter() {
        let Statement::ExpressionStatement(statement) = statement else { continue };
        let Expression::AssignmentExpression(assignment) = &statement.expression else { continue };
        let AssignmentTarget::StaticMemberExpression(member) = &assignment.left else { continue };
        let Expression::Identifier(object) = &member.object else { continue };
        if member.property.name != "template" {
            continue;
        }
        if let Some(template) = template_name(&assignment.right) {
            found.push((object.name.to_string(), template));
        }
    }
    found
}

pub fn visit_file(
    program: &Program<'_>,
    file_path: &str,
    exports: &HashMap<String, JsExportKind>,
    import_bindings: &HashMap<String, ImportSource>,
) -> (Vec<ComponentDescriptor>, Vec<JsDeclaration>, Vec<String>) {
    let mut visitor = JSArchBuilderVisitor::new(file_path.to_string(), exports, import_bindings);
    visitor.visit_program(program);
    // Assigned after the class, so it wins over a `static template` (runtime order)
    // to the class of the module's top level, never a namesake inside a function
    let top_level = top_level_classes(program);
    for (class_name, template) in assigned_templates(program) {
        let Some((_, byte)) = top_level.iter().rev().find(|(name, _)| *name == class_name) else { continue };
        if let Some(descriptor) = visitor.descriptors.iter_mut().find(|d| d.class_name == class_name && d.class_name_byte == *byte) {
            descriptor.template = Some(template);
        }
    }
    for (class_name, names) in assigned_prop_names(program) {
        let Some((_, byte)) = top_level.iter().rev().find(|(name, _)| *name == class_name) else { continue };
        if let Some(descriptor) = visitor.descriptors.iter_mut().find(|d| d.class_name == class_name && d.class_name_byte == *byte) {
            descriptor.prop_names.extend(names);
        }
    }
    for (class_name, map) in assigned_component_maps(program) {
        let Some((_, byte)) = top_level.iter().rev().find(|(name, _)| *name == class_name) else { continue };
        if let Some(descriptor) = visitor.descriptors.iter_mut().find(|d| d.class_name == class_name && d.class_name_byte == *byte) {
            let target = &mut descriptor.component_map;
            target.own |= map.own;
            target.entries.extend(map.entries);
            target.spreads.extend(map.spreads);
        }
    }
    for descriptor in visitor.descriptors.iter_mut() {
        let map = &mut descriptor.component_map;
        map.spread_imports = map.spreads.iter().filter_map(|name| Some((name.clone(), import_bindings.get(name.as_str())?.clone()))).collect();
    }
    (visitor.descriptors, visitor.decls, visitor.inline_templates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc::allocator::Allocator;
    use oxc::parser::Parser;
    use oxc::span::SourceType;

    fn visit(src: &str, exports: &[(&str, JsExportKind)]) -> (Vec<ComponentDescriptor>, Vec<JsDeclaration>) {
        let allocator = Allocator::default();
        let source_type = SourceType::from_path(std::path::Path::new("/mod/foo.js")).unwrap_or_default();
        let ret = Parser::new(&allocator, src, source_type).parse();
        let program = allocator.alloc(ret.program);
        let map: HashMap<String, JsExportKind> = exports.iter().map(|(n, k)| (n.to_string(), *k)).collect();
        let (descriptors, decls, _) = visit_file(program, "/mod/foo.js", &map, &HashMap::default());
        (descriptors, decls)
    }

    fn descriptors_of(src: &str, exports: &[(&str, JsExportKind)]) -> Vec<ComponentDescriptor> {
        visit(src, exports).0
    }

    fn decls_of(src: &str) -> Vec<JsDeclaration> {
        visit(src, &[]).1
    }

    /// (name, kind, container) — the triple a workspace-symbol result is built from.
    fn shape(decls: &[JsDeclaration]) -> Vec<(&str, SymbolKind, Option<&str>)> {
        decls.iter().map(|d| (d.name.as_str(), d.kind, d.container.as_ref().map(|c| c.as_str()))).collect()
    }

    #[test]
    fn visit_file_stamps_each_descriptor_with_its_export_kind() {
        // Only the names present in the exports map are exported; the rest default to `None`
        // (the shim path). This is the capture the doc's `import` line depends on.
        let descs = descriptors_of(
            "class Foo {}\nclass Bar {}\nclass Baz {}",
            &[("Foo", JsExportKind::Named), ("Baz", JsExportKind::Default)],
        );
        let kind = |name: &str| descs.iter().find(|d| d.class_name == name).unwrap().export_kind;
        assert_eq!(kind("Foo"), JsExportKind::Named);
        assert_eq!(kind("Bar"), JsExportKind::None);
        assert_eq!(kind("Baz"), JsExportKind::Default);
    }

    fn template_of(src: &str, class: &str) -> Option<(String, String)> {
        let descs = descriptors_of(src, &[]);
        let template = descs.iter().find(|d| d.class_name == class)?.template.clone()?;
        let shown = src[usize::from(template.range.start())..usize::from(template.range.end())].to_string();
        Some((template.t_name, shown))
    }

    #[test]
    fn template_in_backticks_without_substitution_is_linked() {
        let src = "class A { static template = `m.A`; }\nclass B { static template = `m.${x}`; }";
        assert_eq!(template_of(src, "A"), Some(("m.A".to_string(), "m.A".to_string())));
        assert_eq!(template_of(src, "B"), None);
    }

    #[test]
    fn template_assigned_after_the_class_is_linked_in_either_quoting() {
        let src = "class A {}\nA.template = \"m.A\";\nclass B {}\nB.template = 'm.B';\nclass C {}\nC.template = `m.C`;";
        assert_eq!(template_of(src, "A"), Some(("m.A".to_string(), "m.A".to_string())));
        assert_eq!(template_of(src, "B"), Some(("m.B".to_string(), "m.B".to_string())));
        assert_eq!(template_of(src, "C"), Some(("m.C".to_string(), "m.C".to_string())));
    }

    #[test]
    fn template_assigned_goes_to_the_class_of_the_top_level() {
        let src = "function wrap() { class Twin {} }\nexport class Twin {}\nTwin.template = \"m.Twin\";\nfunction other() { class Only {} }\nOnly.template = \"m.Only\";\nexport default class Dflt {}\nDflt.template = \"m.D\";";
        let descs = descriptors_of(src, &[]);
        let twins: Vec<_> = descs.iter().filter(|d| d.class_name == "Twin").collect();
        assert_eq!(twins.len(), 2);
        assert!(twins[0].template.is_none(), "the namesake inside a function");
        assert_eq!(twins[1].template.as_ref().map(|t| t.t_name.as_str()), Some("m.Twin"));
        assert_eq!(template_of(src, "Only"), None, "no class of that name at the top level");
        assert_eq!(template_of(src, "Dflt").map(|t| t.0), Some("m.D".to_string()));
    }

    #[test]
    fn template_assigned_to_a_non_class_or_inside_a_function_is_not_linked() {
        let src = "class A {}\nconst o = {};\no.template = \"m.O\";\nImported.template = \"m.I\";\nfunction f() { A.template = \"m.A\"; }\nA.template = x;\nA.other = \"m.X\";";
        assert_eq!(template_of(src, "A"), None);
        assert_eq!(descriptors_of(src, &[]).len(), 1);
    }

    #[test]
    fn prop_names_maps_and_static_templates_are_indexed() {
        let src = "class A { static props = [\"a\", \"b?\", \"*\"]; static components = { X, Y: Z, ...B.components }; static rows = \"m.Rows\"; }\nclass B { setup() { useProps.static(\"s\", t.string()); } }\nObject.assign(B.components, { W });\nB.props = [\"p\"];";
        let descs = descriptors_of(src, &[]);
        let (a, b) = (&descs[0], &descs[1]);
        let names = |d: &ComponentDescriptor| d.prop_names.iter().map(|(n, r)| (n.to_string(), src[usize::from(r.start())..usize::from(r.end())].to_string())).collect::<Vec<_>>();
        assert_eq!(names(a), vec![("a".to_string(), "a".to_string()), ("b".to_string(), "b".to_string())]);
        assert_eq!(names(b), vec![("s".to_string(), "s".to_string()), ("p".to_string(), "p".to_string())]);
        let keys: Vec<String> = a.component_map.entries.iter().map(|(k, _)| k.to_string()).collect();
        assert_eq!(keys, vec!["X", "Y"]);
        assert!(a.component_map.own && a.component_map.spreads.iter().any(|s| s.as_str() == "B"));
        assert!(!b.component_map.own && b.component_map.entries.len() == 1);
        assert_eq!(a.static_templates, vec!["m.Rows".to_string()]);
    }

    #[test]
    fn decls_collect_classes_members_and_functions() {
        let decls = decls_of(
            r#"
            export class ListRenderer extends Component {
                static template = "web.ListRenderer";
                constructor() { super(); }
                setup() { this.x = 1; }
                get rowCount() { return 0; }
                set rowCount(v) {}
                static makeKey(r) { return r.id; }
            }
            export function formatDate(d) { return d; }
            "#,
        );
        assert_eq!(shape(&decls), vec![
            ("ListRenderer", SymbolKind::CLASS, None),
            ("setup", SymbolKind::METHOD, Some("ListRenderer")),
            ("rowCount", SymbolKind::PROPERTY, Some("ListRenderer")),
            ("rowCount", SymbolKind::PROPERTY, Some("ListRenderer")),
            ("makeKey", SymbolKind::METHOD, Some("ListRenderer")),
            ("formatDate", SymbolKind::FUNCTION, None),
        ]);
    }

    #[test]
    fn decls_take_function_valued_consts_but_no_data_consts() {
        let decls = decls_of(
            r#"
            export const patch = (obj, ext) => {};
            const legacy = function (a) { return a; };
            const Anon = class extends Component { onClick() {} };
            const Named = class Inner { m() {} };
            const FIELD_TYPES = { char: 1 };
            const RE = /ab+c/;
            export const LIMIT = 80;
            "#,
        );
        assert_eq!(shape(&decls), vec![
            ("patch", SymbolKind::FUNCTION, None),
            ("legacy", SymbolKind::FUNCTION, None),
            // The anonymous class takes its binding's name, and owns its members.
            ("Anon", SymbolKind::CLASS, None),
            ("onClick", SymbolKind::METHOD, Some("Anon")),
            // A *named* class expression is reported once, under its own name.
            ("Inner", SymbolKind::CLASS, None),
            ("m", SymbolKind::METHOD, Some("Inner")),
        ]);
    }

    #[test]
    fn decls_skip_locals_nested_in_a_function_body() {
        // The noise gate: only module-scope bindings are declarations. Object-literal methods
        // (the registry idiom) are function expressions, not class members — also out.
        let decls = decls_of(
            r#"
            export function useThing() {
                const helper = () => {};
                const Inner = class {};
                return { start() {} };
            }
            registry.category("services").add("thing", { start() {} });
            "#,
        );
        assert_eq!(shape(&decls), vec![("useThing", SymbolKind::FUNCTION, None)]);
    }

    #[test]
    fn decl_range_covers_the_name_only() {
        let src = "class ListRenderer {}";
        let decls = decls_of(src);
        let range = decls[0].range;
        assert_eq!(&src[usize::from(range.start())..usize::from(range.end())], "ListRenderer");
    }
}
