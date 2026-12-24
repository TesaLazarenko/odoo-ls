//! The registry key index (docs/work/js-impl/DESIGN-C.md, sections 2 and 3).
//!
//! `registry.category("fields").add("char", charField)` puts a value under the key `char` of the category `fields`.
//! The key is named later as a string in JS (`useService("orm")`) or in XML (`widget="char"`). This module extracts
//! those registrations and uses ([`extract`], one walk of the syntax tree that runs in the parse workers) and keeps
//! them per file ([`JsRegistryMgr`], filled by `FileInfo::apply_parsed_js` and emptied by `FileMgr::delete_entry`).
//!
//! What later steps build on:
//! * [`JsKeyValue`] has the name of the registered value, how its file exports it and where it imports it from
//!   (the declarations of the services, F1);
//! * [`JsRegistryMgr::generation`] rises only when a registration changes in a way a declaration can show, never when
//!   a position moves;
//! * [`JsRegistryMgr::adds`], [`keys`](JsRegistryMgr::keys), [`is_open`](JsRegistryMgr::is_open),
//!   [`uses`](JsRegistryMgr::uses) and [`all_adds`](JsRegistryMgr::all_adds) answer what F4 and F6 ask.

use oxc::ast::ast::{
    ArrayExpression, ArrowFunctionExpression, AssignmentExpression, AssignmentTarget, BindingPattern, BlockStatement, CallExpression, CatchClause, Class, ClassElement,
    ComputedMemberExpression, Declaration, Expression, ForInStatement, ForOfStatement, ForStatement, FormalParameters, Function, ObjectExpression, ObjectPropertyKind, Program, PropertyDefinition,
    PropertyKey, Statement, StaticMemberExpression, VariableDeclaration, VariableDeclarationKind, VariableDeclarator,
};
use oxc::ast_visit::{Visit, walk};
use oxc::span::GetSpan;
use oxc::syntax::scope::ScopeFlags;
use ruff_text_size::{TextRange, TextSize};
use slotmap::{new_key_type, SlotMap};

use crate::{
    constants::OYarn,
    core::{
        js_arch_builder::{ImportSource, JsExportKind, JsImportKind},
        js_import_graph::resolve_import_specifier,
        js_last_good::relocate,
    },
    threads::SessionInfo,
    utils::{HashMap, HashSet},
};

/// A yarn of any text
fn y(text: impl Into<String>) -> OYarn {
    OYarn::from(text.into())
}

/// Joins the names of a sub-registry: `discuss.call/actions` is a real category name, so `/` cannot join them
pub const SEP: char = '\u{1f}';

/// The category of a record
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CategoryRef {
    /// The names from the root, joined by [`SEP`]
    Path(OYarn),
    /// A constant of another module (`import { keysRegistry } from "..."`), followed by the sub-registries below it.
    /// Resolved when asked, so that the order in which the files load cannot matter.
    Imported(Box<ImportedCategory>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedCategory {
    pub source: ImportSource,
    /// The names below the constant, joined by [`SEP`]; empty for the constant itself
    pub sub: OYarn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsKeyOp {
    /// `.add("key", value)`. `force`: the third argument says `force: true`, so it wins at run time.
    Add { force: bool },
    /// `.add(<not a string>, ..)`: the category is open, its keys are not all known
    ComputedAdd,
    /// `.remove("key")`: only a reference, it applies to one asset bundle
    Remove,
    /// `.get("key")`, `.contains("key")`
    Read,
    /// `useService("key")`, and the lists `services: [..]`, `static services = [..]`, `X.services = [..]`
    UseService,
    /// An element of `dependencies: [..]` in an object that has `start`
    Dependency,
    /// `env.services.key`, `env.services["key"]`, `this.services.key`, `getService("key")`: never reported on
    ServiceMember,
}

/// What a registration puts under its key
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct JsKeyValue {
    /// The identifier or class name written as the value
    pub name: Option<OYarn>,
    /// How the file exports `name`
    pub export: Option<JsExportKind>,
    /// Where the file imports `name` from
    pub import: Option<ImportSource>,
    /// `component` of the value object, or the class itself for a class value
    pub component: Option<OYarn>,
    /// `supportedTypes` of the value object or of the value class
    pub supported_types: Vec<OYarn>,
    /// The object literal that is the value (written there, or the named constant of the file)
    pub object: Option<TextRange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsKeyRecord {
    pub category: CategoryRef,
    /// Empty for [`JsKeyOp::ComputedAdd`]
    pub key: OYarn,
    /// Byte range of the key text, without quotes (of the identifier for `this.services.key`)
    pub range: TextRange,
    pub op: JsKeyOp,
    /// Only on [`JsKeyOp::Add`]
    pub value: Option<Box<JsKeyValue>>,
}

/// A service that returns `Object.create(usePlugin(X))`: to TypeScript that is `any`, and the names it redefines on
/// the object are not the ones of the plugin (`ui.isSmall` is a value, `UIPlugin.isSmall` a function). See
/// [`wrappers_of`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginWrapper {
    /// The plugin class written in `usePlugin(..)`
    pub plugin: OYarn,
    /// Where the file imports the class from
    pub import: Option<ImportSource>,
    /// How the file exports the class, when it holds it
    pub export: Option<JsExportKind>,
    /// The names the wrapper defines or assigns on the object, sorted, without `toString`
    pub names: Vec<OYarn>,
    /// Where `Object.create(` stands in the file
    pub at: u32,
}

/// What one file contributes
#[derive(Debug, Clone, Default)]
pub struct JsRegistryFile {
    pub records: Vec<JsKeyRecord>,
    pub wrappers: Vec<PluginWrapper>,
    /// The module-level constants that hold a category: `const fieldRegistry = registry.category("fields")`
    pub constants: Vec<(OYarn, CategoryRef)>,
    /// The names written in `.category("name")`, whatever is done with the registry (a registration, a read)
    pub mentioned: Vec<OYarn>,
}

// ————————————————————————————————————————————— extraction —————————————————————————————————————————————

/// The words one of which a file must hold to have anything to extract
const NEEDLES: [&str; 8] = ["registry", "useService", "getService", "services", "dependencies", "registerWebsitePreviewTour", "registerThemeHomepageTour", "registerBackendAndFrontendTour"];

/// The helpers of the tests that register a tour under the name of their first argument
const TOUR_HELPERS: [&str; 3] = ["registerWebsitePreviewTour", "registerThemeHomepageTour", "registerBackendAndFrontendTour"];

/// The registry records of a parsed module. `imports` maps a local name to what it imports, `exports` a local name to
/// how the module exports it.
pub fn extract(program: &Program<'_>, source: &str, exports: &HashMap<String, JsExportKind>, imports: &HashMap<String, ImportSource>) -> JsRegistryFile {
    if !NEEDLES.iter().any(|needle| source.contains(needle)) {
        return JsRegistryFile::default();
    }
    let mut extractor = Extractor {
        imports,
        exports,
        categories: HashMap::default(),
        strings: HashMap::default(),
        objects: HashMap::default(),
        classes: HashMap::default(),
        frames: vec![],
        in_const: false,
        own_services: own_services_ranges(program, source),
        out: JsRegistryFile::default(),
    };
    extractor.collect_module_level(program);
    extractor.visit_program(program);
    extractor.tour_helpers(program);
    // an outer call of a chain is visited first: source order
    extractor.out.records.sort_by_key(|record| record.range.start());
    extractor.out.wrappers = wrappers_of(source, imports, exports);
    extractor.out.mentioned = mentioned_categories(source);
    extractor.out
}

/// The names that `.category("name")` is written with in the text of a file (any quote)
fn mentioned_categories(source: &str) -> Vec<OYarn> {
    let mut names: Vec<OYarn> = vec![];
    for (at, _) in source.match_indices("category(") {
        let rest = source[at + "category(".len()..].trim_start();
        let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'' | '`')) else { continue };
        let Some(end) = rest[1..].find(quote) else { continue };
        let name = &rest[1..1 + end];
        if !name.is_empty() && !name.contains(['\n', '$']) {
            let name = y(name.to_string());
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// The places of the assignments of `this.services` that are not the services of the environment
fn own_services_assignments(source: &str) -> Vec<usize> {
    source.match_indices("this.services").filter_map(|(at, found)| {
        let rest = source[at + found.len()..].trim_start();
        let value = rest.strip_prefix('=').filter(|rest| !rest.starts_with('='))?;
        let value = value.trim_start();
        (!(value.starts_with("this.env.services") || value.starts_with("env.services") || value.starts_with("useEnv()") || value.starts_with("useService") || value.starts_with("useServices"))).then_some(at)
    }).collect()
}

/// The classes of the file that have services of their own (`this.services = {..}`): `this.services` there is not the services
/// of the environment. An assignment outside any class makes the whole file such.
fn own_services_ranges(program: &Program<'_>, source: &str) -> Vec<TextRange> {
    let assignments = own_services_assignments(source);
    if assignments.is_empty() {
        return vec![];
    }
    struct Classes {
        ranges: Vec<(usize, usize)>,
    }
    impl<'a> Visit<'a> for Classes {
        fn visit_class(&mut self, it: &Class<'a>) {
            self.ranges.push((it.span.start as usize, it.span.end as usize));
        }
    }
    let mut classes = Classes { ranges: vec![] };
    classes.visit_program(program);
    let mut out: Vec<TextRange> = vec![];
    for at in assignments {
        match classes.ranges.iter().find(|(start, end)| *start <= at && at < *end) {
            Some((start, end)) => out.push(TextRange::new(TextSize::new(*start as u32), TextSize::new(*end as u32))),
            None => return vec![TextRange::new(TextSize::new(0), TextSize::new(source.len() as u32))],
        }
    }
    out
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// The text of an identifier at the start of `text` (after spaces), if there is one
fn ident_at(text: &str) -> Option<&str> {
    let text = text.trim_start();
    let end = text.bytes().position(|b| !is_ident_byte(b)).unwrap_or(text.len());
    (end > 0 && !text.as_bytes()[0].is_ascii_digit()).then(|| &text[..end])
}

/// The plugin wrappers of a module: `const service = Object.create(usePlugin(X))` or `Object.create(plugin)` with
/// `const plugin = usePlugin(X)`, and the names redefined on `service` by `Object.defineProperty(service, "n"` and
/// `service.n = `. A text scan: the shape is a convention of Odoo 20 (six files), and a miss only means `any`.
fn wrappers_of(source: &str, imports: &HashMap<String, ImportSource>, exports: &HashMap<String, JsExportKind>) -> Vec<PluginWrapper> {
    const CREATE: &str = "Object.create(";
    if !source.contains("usePlugin(") || !source.contains(CREATE) {
        return vec![];
    }
    let mut found = vec![];
    for (at, _) in source.match_indices(CREATE) {
        // `NAME =` before the call, on the same line
        let line_start = source[..at].rfind('\n').map_or(0, |n| n + 1);
        let before = source[line_start..at].trim_end();
        let Some(before) = before.strip_suffix('=').filter(|b| !b.ends_with(['=', '!', '<', '>'])) else { continue };
        let before = before.trim_end();
        let name_start = before.bytes().rposition(|b| !is_ident_byte(b)).map_or(0, |n| n + 1);
        let object = &before[name_start..];
        if object.is_empty() {
            continue;
        }
        // the argument
        let argument = source[at + CREATE.len()..].trim_start();
        let plugin = if let Some(inner) = argument.strip_prefix("usePlugin(") {
            ident_at(inner).map(str::to_string)
        } else {
            ident_at(argument).and_then(|variable| {
                let needle = format!("{variable} = usePlugin(");
                source.find(&needle).and_then(|n| ident_at(&source[n + needle.len()..])).map(str::to_string)
            })
        };
        let Some(plugin) = plugin else { continue };
        let mut names: Vec<String> = vec![];
        let define = format!("Object.defineProperty({object},");
        for (n, _) in source.match_indices(&define) {
            let rest = source[n + define.len()..].trim_start();
            if let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\''))
                && let Some(end) = rest[1..].find(quote)
            {
                names.push(rest[1..1 + end].to_string());
            }
        }
        let assign = format!("{object}.");
        for (n, _) in source.match_indices(&assign) {
            if n > 0 && is_ident_byte(source.as_bytes()[n - 1]) || source.as_bytes().get(n.wrapping_sub(1)) == Some(&b'.') {
                continue;
            }
            let rest = &source[n + assign.len()..];
            let Some(member) = ident_at(rest) else { continue };
            let after = rest[member.len()..].trim_start();
            if after.starts_with('=') && !after.starts_with("==") {
                names.push(member.to_string());
            }
        }
        names.retain(|name| name != "toString" && !name.is_empty());
        names.sort();
        names.dedup();
        found.push(PluginWrapper {
            import: imports.get(&plugin).cloned(),
            export: exports.get(&plugin).copied(),
            names: names.into_iter().map(y).collect(),
            plugin: y(plugin),
            at: at as u32,
        });
    }
    found
}

/// The names a function hides, and the categories it holds in constants
#[derive(Default)]
struct Frame {
    hidden: HashSet<String>,
    categories: HashMap<String, CategoryRef>,
}

struct Extractor<'a, 'e> {
    imports: &'e HashMap<String, ImportSource>,
    exports: &'e HashMap<String, JsExportKind>,
    /// Module-level constants holding a category
    categories: HashMap<&'a str, CategoryRef>,
    /// Module-level string constants: value and range of the content
    strings: HashMap<&'a str, (String, TextRange)>,
    /// Module-level constants holding an object
    objects: HashMap<&'a str, &'a ObjectExpression<'a>>,
    classes: HashMap<&'a str, &'a Class<'a>>,
    frames: Vec<Frame>,
    /// The declaration being walked is a `const`
    in_const: bool,
    /// The file gives `this.services` a value of its own: `this.services.x` is then no service
    own_services: Vec<TextRange>,
    out: JsRegistryFile,
}

/// The text of a string literal, or of a template literal without substitution, and the range of its content
fn literal_text(expression: &Expression<'_>) -> Option<(String, TextRange)> {
    match expression.without_parentheses() {
        Expression::StringLiteral(lit) => {
            let value = lit.value.as_str()?;
            Some((value.to_string(), content_range(lit.span.start, lit.span.end)))
        }
        Expression::TemplateLiteral(lit) if lit.expressions.is_empty() && lit.quasis.len() == 1 => {
            let quasi = &lit.quasis[0];
            let value = quasi.value.cooked.as_ref().map_or_else(|| quasi.value.raw.to_string(), |cooked| cooked.display().to_string());
            Some((value, content_range(lit.span.start, lit.span.end)))
        }
        _ => None,
    }
}

fn content_range(start: u32, end: u32) -> TextRange {
    TextRange::new(TextSize::new(start + 1), TextSize::new(end.saturating_sub(1).max(start + 1)))
}

fn property_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(ident) => Some(ident.name.to_string()),
        PropertyKey::StringLiteral(lit) => lit.value.as_str().map(str::to_string),
        _ => None,
    }
}

fn join(base: &str, name: &str) -> OYarn {
    if base.is_empty() { y(name) } else { y(format!("{base}{SEP}{name}")) }
}

fn push_sub(category: CategoryRef, name: &str) -> CategoryRef {
    match category {
        CategoryRef::Path(path) => CategoryRef::Path(join(path.as_str(), name)),
        CategoryRef::Imported(mut imported) => {
            imported.sub = join(imported.sub.as_str(), name);
            CategoryRef::Imported(imported)
        }
    }
}

impl<'a, 'e> Extractor<'a, 'e> {
    /// The constants of the top level, in order, so that the walk finds them from any function and any position
    fn collect_module_level(&mut self, program: &'a Program<'a>) {
        for statement in program.body.iter() {
            let declaration = match statement {
                Statement::VariableDeclaration(declaration) => Some(&**declaration),
                Statement::ExportDeclaration(export) => match &export.declaration {
                    Declaration::VariableDeclaration(declaration) => Some(&**declaration),
                    Declaration::ClassDeclaration(class) => {
                        if let Some(id) = &class.id {
                            self.classes.insert(id.name.as_str(), class);
                        }
                        None
                    }
                    _ => None,
                },
                Statement::ClassDeclaration(class) => {
                    if let Some(id) = &class.id {
                        self.classes.insert(id.name.as_str(), class);
                    }
                    None
                }
                _ => None,
            };
            let Some(declaration) = declaration else { continue };
            if declaration.kind != VariableDeclarationKind::Const {
                continue;
            }
            for declarator in declaration.declarations.iter() {
                let (BindingPattern::BindingIdentifier(id), Some(init)) = (&declarator.id, &declarator.init) else { continue };
                let name = id.name.as_str();
                if let Some(category) = self.category_of(init) {
                    self.out.constants.push((y(name), category.clone()));
                    self.categories.insert(name, category);
                } else if let Some((value, range)) = literal_text(init) {
                    self.strings.insert(name, (value, range));
                } else if let Expression::ObjectExpression(object) = init.without_parentheses() {
                    self.objects.insert(name, object);
                } else if let Expression::ClassExpression(class) = init.without_parentheses() {
                    self.classes.insert(name, class);
                }
            }
        }
    }

    /// The category an expression holds: `registry.category("a").category("b")`, a constant of the file (a function
    /// parameter of the same name hides it) or an imported constant. Chained `.add(..)` calls give the category back.
    fn category_of(&self, expression: &Expression<'_>) -> Option<CategoryRef> {
        match expression.without_parentheses() {
            Expression::CallExpression(call) => {
                let Expression::StaticMemberExpression(member) = call.callee.without_parentheses() else { return None };
                match member.property.name.as_str() {
                    "category" => {
                        let (name, _) = literal_text(call.arguments.first()?.as_expression()?)?;
                        if self.is_registry_root(&member.object) {
                            Some(CategoryRef::Path(y(name)))
                        } else {
                            Some(push_sub(self.category_of(&member.object)?, &name))
                        }
                    }
                    // `add` and `remove` give the registry back
                    "add" | "remove" => self.category_of(&member.object),
                    _ => None,
                }
            }
            Expression::Identifier(id) => self.lookup(id.name.as_str()),
            _ => None,
        }
    }

    /// `registry`, imported from a module whose name ends in `/registry`
    fn is_registry_root(&self, expression: &Expression<'_>) -> bool {
        let Expression::Identifier(id) = expression.without_parentheses() else { return false };
        if self.is_hidden(id.name.as_str()) {
            return false;
        }
        self.imports.get(id.name.as_str()).is_some_and(|import| {
            import.specifier.ends_with("/registry") && matches!(&import.kind, JsImportKind::Named(name) if name == "registry")
        })
    }

    fn is_hidden(&self, name: &str) -> bool {
        for frame in self.frames.iter().rev() {
            if frame.hidden.contains(name) {
                return true;
            }
            if frame.categories.contains_key(name) {
                return false;
            }
        }
        false
    }

    fn lookup(&self, name: &str) -> Option<CategoryRef> {
        for frame in self.frames.iter().rev() {
            if let Some(category) = frame.categories.get(name) {
                return Some(category.clone());
            }
            if frame.hidden.contains(name) {
                return None;
            }
        }
        if let Some(category) = self.categories.get(name) {
            return Some(category.clone());
        }
        let import = self.imports.get(name)?;
        // a library is no registry constant
        if !import.specifier.starts_with('.') && (!import.specifier.starts_with('@') || import.specifier.starts_with("@odoo/")) {
            return None;
        }
        matches!(import.kind, JsImportKind::Named(_)).then(|| CategoryRef::Imported(Box::new(ImportedCategory { source: import.clone(), sub: y("") })))
    }

    /// The key an expression names: a literal, or a string constant of the module
    fn key_of(&self, expression: &Expression<'_>) -> Option<(String, TextRange)> {
        if let Some(found) = literal_text(expression) {
            return Some(found);
        }
        let Expression::Identifier(id) = expression.without_parentheses() else { return None };
        if self.is_hidden(id.name.as_str()) {
            return None;
        }
        self.strings.get(id.name.as_str()).cloned()
    }

    fn push(&mut self, category: CategoryRef, key: String, range: TextRange, op: JsKeyOp, value: Option<Box<JsKeyValue>>) {
        self.out.records.push(JsKeyRecord { category, key: y(key), range, op, value });
    }

    /// A call of an imported helper that registers a tour (`registerWebsitePreviewTour("name", ..)`), as a statement of the module
    fn tour_helpers(&mut self, program: &Program<'_>) {
        for statement in program.body.iter() {
            let Statement::ExpressionStatement(statement) = statement else { continue };
            let Expression::CallExpression(call) = statement.expression.without_parentheses() else { continue };
            let Expression::Identifier(callee) = &call.callee else { continue };
            let Some(source) = self.imports.get(callee.name.as_str()) else { continue };
            if !matches!(&source.kind, JsImportKind::Named(name) if TOUR_HELPERS.contains(&name.as_str())) {
                continue;
            }
            if let Some((key, range)) = call.arguments.first().and_then(|argument| argument.as_expression()).and_then(literal_text) {
                self.push(CategoryRef::Path(y("web_tour.tours")), key, range, JsKeyOp::Add { force: false }, None);
            }
        }
    }

    fn services(&self) -> CategoryRef {
        CategoryRef::Path(y("services"))
    }

    /// The value of a registration: `component` and `supportedTypes` come from the object, written there or in a
    /// constant of the file
    fn value_of(&self, expression: &Expression<'_>) -> Option<Box<JsKeyValue>> {
        let mut value = JsKeyValue::default();
        match expression.without_parentheses() {
            Expression::Identifier(id) => {
                let name = id.name.as_str();
                value.name = Some(y(name));
                value.export = Some(self.exports.get(name).copied().unwrap_or(JsExportKind::None));
                value.import = self.imports.get(name).cloned();
                if let Some(object) = self.objects.get(name) {
                    self.read_object(object, &mut value);
                } else if let Some(class) = self.classes.get(name) {
                    value.component = Some(y(name));
                    value.supported_types = class_supported_types(class);
                }
            }
            Expression::ObjectExpression(object) => self.read_object(object, &mut value),
            Expression::ClassExpression(class) => {
                if let Some(id) = &class.id {
                    value.name = Some(y(id.name.as_str()));
                }
                value.supported_types = class_supported_types(class);
            }
            _ => return None,
        }
        Some(Box::new(value))
    }

    fn read_object(&self, object: &ObjectExpression<'_>, value: &mut JsKeyValue) {
        value.object = Some(TextRange::new(TextSize::new(object.span.start), TextSize::new(object.span.end)));
        for property in object.properties.iter() {
            let ObjectPropertyKind::ObjectProperty(property) = property else { continue };
            match property_name(&property.key).as_deref() {
                Some("component") => {
                    if let Expression::Identifier(id) = property.value.without_parentheses() {
                        value.component = Some(y(id.name.as_str()));
                    }
                }
                Some("supportedTypes") => value.supported_types = string_array(&property.value),
                _ => {}
            }
        }
    }

    fn on_call(&mut self, call: &CallExpression<'a>) {
        match call.callee.without_parentheses() {
            Expression::Identifier(id) => {
                let op = match id.name.as_str() {
                    "useService" => JsKeyOp::UseService,
                    "getService" => JsKeyOp::ServiceMember,
                    _ => return,
                };
                if let Some((key, range)) = call.arguments.first().and_then(|a| a.as_expression()).and_then(literal_text) {
                    let category = self.services();
                    self.push(category, key, range, op, None);
                }
            }
            Expression::StaticMemberExpression(member) => {
                let op = match member.property.name.as_str() {
                    "add" | "remove" | "get" | "contains" => member.property.name.as_str(),
                    _ => return,
                };
                let Some(category) = self.category_of(&member.object) else { return };
                // the first argument names the key
                let first = call.arguments.first().and_then(|a| a.as_expression());
                match op {
                    "add" => {
                        let Some(first) = first else { return };
                        match self.key_of(first) {
                            Some((key, range)) => {
                                let value = call.arguments.get(1).and_then(|a| a.as_expression()).and_then(|e| self.value_of(e));
                                let force = call.arguments.get(2).and_then(|a| a.as_expression()).is_some_and(forces);
                                self.push(category, key, range, JsKeyOp::Add { force }, value);
                            }
                            None => {
                                let range = TextRange::new(TextSize::new(first.span().start), TextSize::new(first.span().end));
                                self.push(category, String::new(), range, JsKeyOp::ComputedAdd, None);
                            }
                        }
                    }
                    "remove" | "get" | "contains" => {
                        if let Some((key, range)) = first.and_then(|e| self.key_of(e)) {
                            self.push(category, key, range, if op == "remove" { JsKeyOp::Remove } else { JsKeyOp::Read }, None);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// The strings of an array that names services
    fn push_service_list(&mut self, array: &ArrayExpression<'_>, op: JsKeyOp) {
        for element in array.elements.iter() {
            if let Some((key, range)) = element.as_expression().and_then(literal_text) {
                let category = self.services();
                self.push(category, key, range, op, None);
            }
        }
    }

    fn on_function(&mut self, params: &FormalParameters<'_>) {
        let mut frame = Frame::default();
        for item in params.items.iter() {
            for id in item.pattern.get_binding_identifiers() {
                frame.hidden.insert(id.name.to_string());
            }
        }
        if let Some(rest) = &params.rest {
            for id in rest.rest.argument.get_binding_identifiers() {
                frame.hidden.insert(id.name.to_string());
            }
        }
        self.frames.push(frame);
    }

    /// `<receiver>.services`: where an interaction object keeps the services
    fn is_services_owner(&self, expression: &Expression<'_>) -> bool {
        let Expression::StaticMemberExpression(member) = expression.without_parentheses() else { return false };
        if member.property.name != "services" {
            return false;
        }
        match member.object.without_parentheses() {
            Expression::ThisExpression(_) => !self.own_services.iter().any(|range| u32::from(range.start()) <= member.span.start && member.span.start < u32::from(range.end())),
            Expression::Identifier(id) => id.name == "env",
            Expression::StaticMemberExpression(inner) => inner.property.name == "env",
            _ => false,
        }
    }
}

/// `{ force: true }`
fn forces(options: &Expression<'_>) -> bool {
    let Expression::ObjectExpression(object) = options.without_parentheses() else { return false };
    object.properties.iter().any(|property| {
        matches!(property, ObjectPropertyKind::ObjectProperty(property)
            if property_name(&property.key).as_deref() == Some("force")
                && matches!(property.value.without_parentheses(), Expression::BooleanLiteral(lit) if lit.value))
    })
}

fn string_array(expression: &Expression<'_>) -> Vec<OYarn> {
    let Expression::ArrayExpression(array) = expression.without_parentheses() else { return vec![] };
    array.elements.iter().filter_map(|element| element.as_expression().and_then(literal_text)).map(|(text, _)| y(text)).collect()
}

fn class_supported_types(class: &Class<'_>) -> Vec<OYarn> {
    class.body.body.iter().find_map(|element| match element {
        ClassElement::PropertyDefinition(property) if property.r#static && property_name(&property.key).as_deref() == Some("supportedTypes") => {
            property.value.as_ref().map(string_array)
        }
        _ => None,
    }).unwrap_or_default()
}

impl<'a, 'e> Visit<'a> for Extractor<'a, 'e> {
    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        self.on_function(&it.params);
        walk::walk_function(self, it, flags);
        self.frames.pop();
    }

    fn visit_arrow_function_expression(&mut self, it: &ArrowFunctionExpression<'a>) {
        self.on_function(&it.params);
        walk::walk_arrow_function_expression(self, it);
        self.frames.pop();
    }

    // a block, a loop and a `catch` have names of their own: a local of the name of a module's category hides it there
    fn visit_block_statement(&mut self, it: &BlockStatement<'a>) {
        self.frames.push(Frame::default());
        walk::walk_block_statement(self, it);
        self.frames.pop();
    }

    fn visit_for_statement(&mut self, it: &ForStatement<'a>) {
        self.frames.push(Frame::default());
        walk::walk_for_statement(self, it);
        self.frames.pop();
    }

    fn visit_for_in_statement(&mut self, it: &ForInStatement<'a>) {
        self.frames.push(Frame::default());
        walk::walk_for_in_statement(self, it);
        self.frames.pop();
    }

    fn visit_for_of_statement(&mut self, it: &ForOfStatement<'a>) {
        self.frames.push(Frame::default());
        walk::walk_for_of_statement(self, it);
        self.frames.pop();
    }

    fn visit_catch_clause(&mut self, it: &CatchClause<'a>) {
        let mut frame = Frame::default();
        if let Some(param) = &it.param {
            frame.hidden.extend(param.pattern.get_binding_identifiers().into_iter().map(|id| id.name.to_string()));
        }
        self.frames.push(frame);
        walk::walk_catch_clause(self, it);
        self.frames.pop();
    }

    fn visit_variable_declaration(&mut self, it: &VariableDeclaration<'a>) {
        let outer = std::mem::replace(&mut self.in_const, it.kind == VariableDeclarationKind::Const);
        walk::walk_variable_declaration(self, it);
        self.in_const = outer;
    }

    /// A local constant that holds a category; any other local of that name hides the module's
    fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
        if !self.frames.is_empty() {
            let category = match (&it.id, &it.init) {
                (BindingPattern::BindingIdentifier(_), Some(init)) if self.in_const => self.category_of(init),
                _ => None,
            };
            let frame = self.frames.last_mut().expect("a frame");
            match (&it.id, category) {
                (BindingPattern::BindingIdentifier(id), Some(category)) => {
                    frame.categories.insert(id.name.to_string(), category);
                }
                (id, _) => {
                    for id in id.get_binding_identifiers() {
                        frame.hidden.insert(id.name.to_string());
                    }
                }
            }
        }
        walk::walk_variable_declarator(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        self.on_call(it);
        walk::walk_call_expression(self, it);
    }

    fn visit_object_expression(&mut self, it: &ObjectExpression<'a>) {
        let mut has_start = false;
        for property in it.properties.iter() {
            if let ObjectPropertyKind::ObjectProperty(property) = property {
                has_start |= property_name(&property.key).as_deref() == Some("start");
            }
        }
        for property in it.properties.iter() {
            let ObjectPropertyKind::ObjectProperty(property) = property else { continue };
            let Expression::ArrayExpression(array) = property.value.without_parentheses() else { continue };
            match property_name(&property.key).as_deref() {
                Some("dependencies") if has_start => self.push_service_list(array, JsKeyOp::Dependency),
                Some("services") => self.push_service_list(array, JsKeyOp::UseService),
                _ => {}
            }
        }
        walk::walk_object_expression(self, it);
    }

    fn visit_property_definition(&mut self, it: &PropertyDefinition<'a>) {
        if it.r#static
            && property_name(&it.key).as_deref() == Some("services")
            && let Some(Expression::ArrayExpression(array)) = it.value.as_ref().map(|value| value.without_parentheses())
        {
            self.push_service_list(array, JsKeyOp::UseService);
        }
        walk::walk_property_definition(self, it);
    }

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        if let AssignmentTarget::StaticMemberExpression(member) = &it.left
            && member.property.name == "services"
            && let Expression::ArrayExpression(array) = it.right.without_parentheses()
        {
            self.push_service_list(array, JsKeyOp::UseService);
        }
        walk::walk_assignment_expression(self, it);
    }

    fn visit_static_member_expression(&mut self, it: &StaticMemberExpression<'a>) {
        if self.is_services_owner(&it.object) {
            let range = TextRange::new(TextSize::new(it.property.span.start), TextSize::new(it.property.span.end));
            let category = self.services();
            self.push(category, it.property.name.to_string(), range, JsKeyOp::ServiceMember, None);
        }
        walk::walk_static_member_expression(self, it);
    }

    fn visit_computed_member_expression(&mut self, it: &ComputedMemberExpression<'a>) {
        if self.is_services_owner(&it.object)
            && let Some((key, range)) = literal_text(&it.expression)
        {
            let category = self.services();
            self.push(category, key, range, JsKeyOp::ServiceMember, None);
        }
        walk::walk_computed_member_expression(self, it);
    }
}

// ————————————————————————————————————————————— the index —————————————————————————————————————————————

new_key_type! { struct RecordKey; }
new_key_type! { struct FileKey; }

#[derive(Debug, Clone)]
struct StoredRecord {
    file: FileKey,
    record: JsKeyRecord,
    /// The file does not parse and its text no longer holds the key (it is being edited): the record is kept for what
    /// needs no position (the keys offered, the declarations), and found again when the text holds the key
    stale: bool,
}

/// How many records of a file that does not parse may be stale
const MAX_STALE: usize = 8;

#[derive(Debug, Clone)]
struct FileEntry {
    path: String,
    records: Vec<RecordKey>,
    constants: Vec<(OYarn, CategoryRef)>,
    wrappers: Vec<PluginWrapper>,
    mentioned: Vec<OYarn>,
    /// What a declaration can show of the file: changes of it raise [`JsRegistryMgr::generation`]
    facts: u64,
}

/// `text` has `key` at `range`, in quotes, or after a dot (`this.services.key`)
fn key_fits(text: &str, range: TextRange, key: &str) -> bool {
    let (start, end) = (range.start().to_usize(), range.end().to_usize());
    if text.get(start..end) != Some(key) || start == 0 {
        return false;
    }
    let before = text.as_bytes()[start - 1];
    let after = text[end..].chars().next();
    before == b'.' || (matches!(before, b'"' | b'\'' | b'`') && after == Some(before as char))
}

fn facts_of(records: &[JsKeyRecord], wrappers: &[PluginWrapper]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    for record in records {
        if !matches!(record.op, JsKeyOp::Add { .. } | JsKeyOp::ComputedAdd) {
            continue;
        }
        let category = match &record.category {
            CategoryRef::Path(path) => path.as_str().to_string(),
            CategoryRef::Imported(imported) => format!("{}{:?}{}", imported.source.specifier, imported.source.kind, imported.sub),
        };
        category.hash(&mut hasher);
        record.key.as_str().hash(&mut hasher);
        if let Some(value) = &record.value {
            value.name.as_ref().map(|name| name.as_str().to_string()).hash(&mut hasher);
            value.export.map(|export| export as u8).hash(&mut hasher);
            value.import.as_ref().map(|import| (import.specifier.clone(), format!("{:?}", import.kind))).hash(&mut hasher);
            // which wrapper is the value's own: the position of the object decides, the position itself is no fact
            let holds: Vec<bool> = wrappers.iter().map(|wrapper| value.object.is_some_and(|object| u32::from(object.start()) <= wrapper.at && wrapper.at < u32::from(object.end()))).collect();
            holds.hash(&mut hasher);
        }
    }
    for wrapper in wrappers {
        (wrapper.plugin.as_str(), wrapper.export.map(|export| export as u8), wrapper.import.as_ref().map(|import| (import.specifier.clone(), format!("{:?}", import.kind)))).hash(&mut hasher);
        for name in &wrapper.names {
            name.as_str().hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// Where the records of a query may be: the files under one of the prefixes, or anywhere
#[derive(Clone, Copy)]
pub enum Scope<'s> {
    Under(&'s [String]),
    Anywhere,
}

impl Scope<'_> {
    fn contains(&self, path: &str) -> bool {
        match self {
            Scope::Anywhere => true,
            Scope::Under(prefixes) => prefixes.iter().any(|prefix| path.starts_with(prefix.as_str())),
        }
    }
}

/// A record of the index with its file
#[derive(Debug, Clone, Copy)]
pub struct Found<'m> {
    pub path: &'m str,
    pub record: &'m JsKeyRecord,
}

#[derive(Debug, Clone, Default)]
pub struct JsRegistryMgr {
    records: SlotMap<RecordKey, StoredRecord>,
    files: SlotMap<FileKey, FileEntry>,
    by_path: HashMap<String, FileKey>,
    /// Every record with a key
    by_key: HashMap<OYarn, Vec<RecordKey>>,
    /// The `Add` and `ComputedAdd` records of a category (not an imported one)
    by_category: HashMap<OYarn, Vec<RecordKey>>,
    /// The records whose category is imported
    imported: Vec<RecordKey>,
    generation: u64,
}

impl JsRegistryMgr {
    /// Rises when a registration is added, removed or changed in a way a declaration shows (key, category, name of the
    /// value, how it is exported or imported); moving it in its file changes nothing.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Replaces what the file contributes
    pub fn index_file(&mut self, path: &str, file: JsRegistryFile) {
        let facts = facts_of(&file.records, &file.wrappers);
        let had = self.forget(path);
        if facts != had.unwrap_or(facts_of(&[], &[])) {
            self.generation += 1;
        }
        if file.records.is_empty() && file.constants.is_empty() && file.wrappers.is_empty() && file.mentioned.is_empty() {
            return;
        }
        let key = self.files.insert(FileEntry { path: path.to_string(), records: vec![], constants: file.constants, wrappers: file.wrappers, mentioned: file.mentioned, facts });
        self.by_path.insert(path.to_string(), key);
        let mut keys = Vec::with_capacity(file.records.len());
        for record in file.records {
            keys.push(self.insert_record(key, record));
        }
        self.files[key].records = keys;
    }

    fn insert_record(&mut self, file: FileKey, record: JsKeyRecord) -> RecordKey {
        let (key, category, op) = (record.key.clone(), record.category.clone(), record.op);
        let record_key = self.records.insert(StoredRecord { file, record, stale: false });
        if !key.is_empty() {
            self.by_key.entry(key).or_default().push(record_key);
        }
        match category {
            CategoryRef::Path(path) => {
                if matches!(op, JsKeyOp::Add { .. } | JsKeyOp::ComputedAdd) {
                    self.by_category.entry(path).or_default().push(record_key);
                }
            }
            CategoryRef::Imported(_) => self.imported.push(record_key),
        }
        record_key
    }

    /// Removes the file; its facts if it had records
    fn forget(&mut self, path: &str) -> Option<u64> {
        let file = self.by_path.remove(path)?;
        let entry = self.files.remove(file)?;
        for record_key in entry.records {
            let Some(stored) = self.records.remove(record_key) else { continue };
            if !stored.record.key.is_empty() {
                Self::unlink(&mut self.by_key, &stored.record.key, record_key);
            }
            match &stored.record.category {
                CategoryRef::Path(category) => Self::unlink(&mut self.by_category, category, record_key),
                CategoryRef::Imported(_) => self.imported.retain(|k| *k != record_key),
            }
        }
        Some(entry.facts)
    }

    fn unlink(map: &mut HashMap<OYarn, Vec<RecordKey>>, name: &OYarn, record_key: RecordKey) {
        if let Some(keys) = map.get_mut(name) {
            keys.retain(|k| *k != record_key);
            if keys.is_empty() {
                map.remove(name);
            }
        }
    }

    pub fn forget_file(&mut self, path: &str) {
        if let Some(facts) = self.forget(path)
            && facts != facts_of(&[], &[])
        {
            self.generation += 1;
        }
    }

    /// The file does not parse: its records stay, moved to the places they have in the text it has now (`previous` is
    /// the text before the change, if it is known; see [`crate::core::js_last_good::relocate`]). A record whose key is
    /// not in the text any more is dropped.
    pub fn keep_file(&mut self, path: &str, previous: Option<&str>, text: &str) {
        let Some(file) = self.by_path.get(path).copied() else { return };
        let keys = self.files[file].records.clone();
        let mut kept = vec![];
        let mut stale = 0;
        for record_key in keys {
            let record = &self.records[record_key].record;
            let (range, name) = (record.range, record.key.clone());
            let computed = record.op == JsKeyOp::ComputedAdd;
            let moved = relocate(
                previous,
                text,
                range,
                |text, range| if computed { text.get(range.start().to_usize()..range.end().to_usize()).is_some() } else { key_fits(text, range, name.as_str()) },
                name.as_str(),
            );
            match moved {
                Some(moved) => {
                    self.records[record_key].record.range = moved;
                    self.records[record_key].stale = false;
                    kept.push(record_key);
                }
                // being edited: the record stays, the last good one, without a place
                None if stale < MAX_STALE => {
                    stale += 1;
                    self.records[record_key].stale = true;
                    kept.push(record_key);
                }
                None => {
                    let stored = self.records.remove(record_key).expect("stored record");
                    if !stored.record.key.is_empty() {
                        Self::unlink(&mut self.by_key, &stored.record.key, record_key);
                    }
                    match &stored.record.category {
                        CategoryRef::Path(category) => Self::unlink(&mut self.by_category, category, record_key),
                        CategoryRef::Imported(_) => self.imported.retain(|k| *k != record_key),
                    }
                }
            }
        }
        self.files[file].records = kept;
        // a dropped registration changes the declarations
        let facts = facts_of(&self.files[file].records.iter().map(|k| self.records[*k].record.clone()).collect::<Vec<_>>(), &self.files[file].wrappers);
        if facts != self.files[file].facts {
            self.files[file].facts = facts;
            self.generation += 1;
        }
    }

    // ————— queries —————

    /// The records of a file, in source order
    pub fn records_in_file<'m>(&'m self, path: &str) -> impl Iterator<Item = &'m JsKeyRecord> + 'm {
        self.by_path.get(path).into_iter().flat_map(move |file| self.files[*file].records.iter()).map(|k| &self.records[*k]).filter(|stored| !stored.stale).map(|stored| &stored.record)
    }

    /// The record of the file whose key text holds `offset`, its ends included
    pub fn record_at(&self, path: &str, offset: usize) -> Option<&JsKeyRecord> {
        self.records_at(path, offset).next()
    }

    /// Every record of the file whose key text holds `offset`: a constant that names the key of two categories has
    /// one for each
    pub fn records_at<'m>(&'m self, path: &str, offset: usize) -> impl Iterator<Item = &'m JsKeyRecord> + 'm {
        self.records_in_file(path).filter(move |record| record.op != JsKeyOp::ComputedAdd && record.range.start().to_usize() <= offset && offset <= record.range.end().to_usize())
    }

    /// The category of a record of `path`, if it can be told now
    pub fn category_path(&self, session: &SessionInfo, path: &str, category: &CategoryRef) -> Option<OYarn> {
        let mut importer = path.to_string();
        let mut category = category.clone();
        for _ in 0..4 {
            match category {
                CategoryRef::Path(path) => return Some(path),
                CategoryRef::Imported(imported) => {
                    let target = resolve_import_specifier(session, &imported.source.specifier, &importer)?;
                    let JsImportKind::Named(name) = &imported.source.kind else { return None };
                    let file = &self.files[*self.by_path.get(&target)?];
                    let (_, held) = file.constants.iter().find(|(constant, _)| constant == name.as_str())?;
                    let sub = imported.sub.clone();
                    category = if sub.is_empty() { held.clone() } else { push_sub(held.clone(), sub.as_str()) };
                    importer = target;
                }
            }
        }
        None
    }

    fn resolved(&self, session: &SessionInfo, stored: &StoredRecord) -> Option<OYarn> {
        match &stored.record.category {
            CategoryRef::Path(path) => Some(path.clone()),
            category => self.category_path(session, &self.files[stored.file].path, category),
        }
    }

    fn found<'m>(&'m self, stored: &'m StoredRecord) -> Found<'m> {
        Found { path: self.files[stored.file].path.as_str(), record: &stored.record }
    }

    /// Every record with this key in this category, whatever its op, in the order of path and position
    pub fn uses<'m>(&'m self, session: &SessionInfo, category: &str, key: &str, scope: Scope) -> Vec<Found<'m>> {
        let mut found: Vec<Found> = self.by_key.get(key).into_iter().flatten()
            .map(|k| &self.records[*k])
            .filter(|stored| !stored.stale && self.resolved(session, stored).is_some_and(|c| c.as_str() == category))
            .map(|stored| self.found(stored))
            .filter(|found| scope.contains(found.path))
            .collect();
        found.sort_by(|a, b| (a.path, a.record.range.start()).cmp(&(b.path, b.record.range.start())));
        found
    }

    /// The registrations of a key: `force` ones first, then by path and position
    pub fn adds<'m>(&'m self, session: &SessionInfo, category: &str, key: &str, scope: Scope) -> Vec<Found<'m>> {
        let mut found = self.uses(session, category, key, scope);
        found.retain(|f| matches!(f.record.op, JsKeyOp::Add { .. }));
        found.sort_by_key(|f| !matches!(f.record.op, JsKeyOp::Add { force: true }));
        found
    }

    /// The registrations of a category, a key once each (the first of them). The files of `static/tests` only with `tests`.
    pub fn keys<'m>(&'m self, session: &SessionInfo, category: &str, scope: Scope, tests: bool) -> Vec<Found<'m>> {
        let mut all: Vec<Found> = self.by_category.get(category).into_iter().flatten().map(|k| &self.records[*k]).map(|s| self.found(s)).collect();
        all.extend(self.imported.iter().map(|k| &self.records[*k]).filter(|s| matches!(s.record.op, JsKeyOp::Add { .. } | JsKeyOp::ComputedAdd))
            .filter(|s| self.resolved(session, s).is_some_and(|c| c.as_str() == category)).map(|s| self.found(s)));
        all.retain(|f| matches!(f.record.op, JsKeyOp::Add { .. }) && scope.contains(f.path) && (tests || !is_test_path(f.path)));
        all.sort_by(|a, b| (a.path, a.record.range.start()).cmp(&(b.path, b.record.range.start())));
        let mut seen: HashSet<&str> = HashSet::default();
        all.retain(|f| seen.insert(f.record.key.as_str()));
        all
    }

    /// The plugin wrappers of a file
    pub fn wrappers_in_file(&self, path: &str) -> &[PluginWrapper] {
        self.by_path.get(path).map_or(&[], |file| self.files[*file].wrappers.as_slice())
    }

    /// The category that the module-level constant `name` of the file `path` holds
    pub fn constant_category(&self, session: &SessionInfo, path: &str, name: &str) -> Option<OYarn> {
        let file = &self.files[*self.by_path.get(path)?];
        let (_, held) = file.constants.iter().find(|(constant, _)| constant == name)?;
        self.category_path(session, path, held)
    }

    /// Some registration of the category has a key that is not a literal, so the keys are not all known
    pub fn is_open(&self, session: &SessionInfo, category: &str, scope: Scope) -> bool {
        self.by_category.get(category).into_iter().flatten().map(|k| &self.records[*k])
            .chain(self.imported.iter().map(|k| &self.records[*k]).filter(|s| self.resolved(session, s).is_some_and(|c| c.as_str() == category)))
            .any(|s| s.record.op == JsKeyOp::ComputedAdd && scope.contains(&self.files[s.file].path) && !is_test_path(&self.files[s.file].path))
    }

    /// The names that code writes in `.category("name")` in the files of `scope` (outside the tests), a registration or a read
    pub fn mentioned_categories(&self, scope: Scope) -> HashSet<OYarn> {
        self.files.values()
            .filter(|file| scope.contains(&file.path) && !is_test_path(&file.path))
            .flat_map(|file| file.mentioned.iter().cloned())
            .collect()
    }

    /// The names of the categories that have a registration, a nested one as its path
    pub fn categories(&self, session: &SessionInfo, scope: Scope) -> Vec<OYarn> {
        self.categories_of(session, scope, true)
    }

    /// The categories a declaration names: those with a registration outside `static/tests`
    pub fn declaring_categories(&self, session: &SessionInfo, scope: Scope) -> Vec<OYarn> {
        self.categories_of(session, scope, false)
    }

    fn categories_of(&self, session: &SessionInfo, scope: Scope, tests: bool) -> Vec<OYarn> {
        let counts = |path: &str| scope.contains(path) && (tests || !is_test_path(path));
        let mut names: HashSet<OYarn> = HashSet::default();
        for (name, keys) in self.by_category.iter() {
            if keys.iter().any(|k| counts(&self.files[self.records[*k].file].path)) {
                names.insert(name.clone());
            }
        }
        for stored in self.imported.iter().map(|k| &self.records[*k]) {
            if counts(&self.files[stored.file].path) && let Some(name) = self.resolved(session, stored) {
                names.insert(name);
            }
        }
        let mut names: Vec<OYarn> = names.into_iter().collect();
        names.sort();
        names
    }

    /// Every registration with a literal key (workspace symbols)
    pub fn all_adds(&self) -> impl Iterator<Item = Found<'_>> {
        self.records.values().filter(|s| !s.stale && matches!(s.record.op, JsKeyOp::Add { .. })).map(|s| self.found(s))
    }

    /// How many records and files, and the bytes the index holds, for the measurements
    pub fn stats(&self) -> RegistryStats {
        let mut stats = RegistryStats { records: self.records.len(), files: self.files.len(), ..Default::default() };
        let heap = |value: &Option<Box<JsKeyValue>>| value.as_ref().map_or(0, |v| {
            std::mem::size_of::<JsKeyValue>()
                + v.name.as_ref().map_or(0, yarn_heap) + v.component.as_ref().map_or(0, yarn_heap)
                + v.supported_types.iter().map(|t| std::mem::size_of::<OYarn>() + yarn_heap(t)).sum::<usize>()
                + v.import.as_ref().map_or(0, |i| i.specifier.len() + std::mem::size_of::<ImportSource>())
        });
        let category_heap = |category: &CategoryRef| match category {
            CategoryRef::Path(path) => yarn_heap(path),
            CategoryRef::Imported(imported) => std::mem::size_of::<ImportedCategory>() + imported.source.specifier.len() + yarn_heap(&imported.sub),
        };
        for stored in self.records.values() {
            stats.bytes += std::mem::size_of::<StoredRecord>() + yarn_heap(&stored.record.key) + heap(&stored.record.value) + category_heap(&stored.record.category);
            stats.by_op[op_index(stored.record.op)] += 1;
            if matches!(stored.record.category, CategoryRef::Imported(_)) {
                stats.imported += 1;
            }
        }
        for file in self.files.values() {
            stats.bytes += std::mem::size_of::<FileEntry>() + file.path.len() + file.records.len() * std::mem::size_of::<RecordKey>()
                + file.constants.iter().map(|(n, c)| std::mem::size_of::<(OYarn, CategoryRef)>() + yarn_heap(n) + category_heap(c)).sum::<usize>();
        }
        // the maps: a slot of a key and a pointer per record, twice at most
        stats.bytes += self.by_key.iter().map(|(k, v)| std::mem::size_of::<OYarn>() + yarn_heap(k) + std::mem::size_of::<Vec<RecordKey>>() + v.capacity() * 8).sum::<usize>();
        stats.bytes += self.by_category.iter().map(|(k, v)| std::mem::size_of::<OYarn>() + yarn_heap(k) + std::mem::size_of::<Vec<RecordKey>>() + v.capacity() * 8).sum::<usize>();
        stats.bytes += self.by_path.keys().map(|k| k.len() + std::mem::size_of::<(String, FileKey)>()).sum::<usize>();
        stats.bytes += self.imported.capacity() * 8;
        stats
    }
}

fn yarn_heap(yarn: &OYarn) -> usize {
    // an interned or inline yarn of up to 15 bytes holds its text in its 16 bytes
    if yarn.len() <= 15 { 0 } else { yarn.len() }
}

fn op_index(op: JsKeyOp) -> usize {
    match op {
        JsKeyOp::Add { .. } => 0,
        JsKeyOp::ComputedAdd => 1,
        JsKeyOp::Remove => 2,
        JsKeyOp::Read => 3,
        JsKeyOp::UseService => 4,
        JsKeyOp::Dependency => 5,
        JsKeyOp::ServiceMember => 6,
    }
}

/// Counts by op: add, computed add, remove, read, use of a service, dependency, member of the services
#[derive(Debug, Clone, Default)]
pub struct RegistryStats {
    pub records: usize,
    pub files: usize,
    pub imported: usize,
    pub bytes: usize,
    pub by_op: [usize; 7],
}

// ————————————————————————————————————— keys of the modules that are not loaded —————————————————————————————————————

/// The answer to "is this key registered anywhere?" (docs/work/js-impl/DESIGN-FG.md, F-1)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Known {
    Known,
    Unknown,
    /// A category with a computed key, a file that does not parse, or a category held in another file: nothing is said
    CannotTell,
}

/// What a JS file of a module that is not loaded registers
#[derive(Debug, Clone, Default)]
struct UnloadedFile {
    module: String,
    /// `(category, key)` of the `.add("key", ..)` calls
    keys: Vec<(OYarn, OYarn)>,
    /// The categories with a computed key outside `static/tests`
    open: Vec<OYarn>,
    /// The file does not parse, or adds to a category that another file holds: any key may be in it
    opaque: bool,
    /// What it adds to, that it imports: a category of another file, or a registry that is no category (`opaque` when that is not found out)
    imported: Vec<crate::core::js_arch_builder::ImportSource>,
}

/// The registrations of the files of modules that are not loaded (`modules_scope = "dependencies"`), read once when a
/// key is not found among the loaded ones. Nothing is loaded for it. A module that loads is left out of the answers.
#[derive(Debug, Clone, Default)]
pub struct UnloadedKeys {
    scanned: bool,
    files: HashMap<String, UnloadedFile>,
    /// Rises when the store changes
    pub generation: u64,
}

/// The registry records of a JS text that no session holds, and whether the text does not parse
pub fn extract_text(contents: &str, path: &str) -> Option<(JsRegistryFile, bool)> {
    use oxc::allocator::Allocator;
    use oxc::parser::Parser;
    use oxc::span::SourceType;
    if path.contains("/static/lib/") || crate::core::js_utils::is_vendored_path(path) || crate::core::js_utils::parse_module_header(contents).is_some_and(|header| header.ignore) {
        return None;
    }
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(crate::core::file_mgr::JS_PARSE_STACK_SIZE)
            .spawn_scoped(scope, || {
                let allocator = Allocator::default();
                let ret = Parser::new(&allocator, contents, SourceType::from_path(std::path::Path::new(path)).unwrap_or_default()).parse();
                if ret.fatal_error {
                    return (JsRegistryFile::default(), true);
                }
                let crate::core::file_mgr::ParsedJsImports { exports, import_bindings, .. } = crate::core::file_mgr::FileInfo::collect_js_imports(&ret.module_record);
                (extract(&ret.program, contents, &exports, &import_bindings), false)
            })
            .ok()?
            .join()
            .ok()
    })
}

fn unloaded_file(module: &str, path: &str, file: JsRegistryFile, fatal: bool) -> UnloadedFile {
    let mut found = UnloadedFile { module: module.to_string(), opaque: fatal, ..Default::default() };
    for record in file.records {
        match (&record.category, record.op) {
            (CategoryRef::Path(category), JsKeyOp::Add { .. }) => found.keys.push((category.clone(), record.key)),
            (CategoryRef::Path(category), JsKeyOp::ComputedAdd) if !is_test_path(path) => found.open.push(category.clone()),
            // the root registry itself (`registry.add(..)`) is no category
            (CategoryRef::Imported(imported), JsKeyOp::Add { .. } | JsKeyOp::ComputedAdd) if imported.sub.is_empty() && imported.source.specifier == "@web/core/registry" => {}
            (CategoryRef::Imported(imported), JsKeyOp::Add { .. } | JsKeyOp::ComputedAdd) if imported.sub.is_empty() && matches!(imported.source.kind, JsImportKind::Named(_)) => found.imported.push(imported.source.clone()),
            (CategoryRef::Imported(_), JsKeyOp::Add { .. } | JsKeyOp::ComputedAdd) => found.opaque = true,
            _ => {}
        }
    }
    found
}

/// Whether `source` (imported by the file `importer`) is found, in the file it comes from, to be a constant that does not hold
/// `registry.category(..)`: a registry of a library, whose keys are no key of ours.
fn is_plain_registry(session: &SessionInfo, importer: &str, source: &crate::core::js_arch_builder::ImportSource) -> bool {
    let JsImportKind::Named(name) = &source.kind else { return false };
    // the file may belong to a module that is not loaded, so it is not in the index of files: relative paths are read from the disk
    let relative = source.specifier.starts_with('.').then(|| {
        let base = std::path::Path::new(importer).parent()?.join(&source.specifier);
        [std::path::PathBuf::from(format!("{}.js", base.display())), base.join("index.js")].into_iter().find(|candidate| candidate.is_file())
    }).flatten();
    let Some(target) = relative.map(|path| path.to_string_lossy().into_owned()).or_else(|| resolve_import_specifier(session, &source.specifier, importer)) else { return false };
    let Ok(text) = std::fs::read_to_string(&target) else { return false };
    let Ok(pattern) = regex::Regex::new(&format!(r"(?:export\s+)?(?:const|let|var)\s+{}\s*=\s*([^;]*)", regex::escape(name.as_str()))) else { return false };
    pattern.captures(&text).is_some_and(|captured| !captured[1].contains("category(") && !captured[1].contains("registry"))
}

impl UnloadedKeys {
    /// Reads the files of the modules `names` of the index again (or for the first time)
    fn read(session: &mut SessionInfo, names: &[String]) {
        let Some(index) = session.sync_odoo.module_index.as_ref() else { return };
        let found = index.map_js_files(names, &["registry", ".add("], |module, path, text| {
            let path = path.to_string_lossy().to_string();
            let (file, fatal) = extract_text(text, &path)?;
            Some((crate::utils::PathSanitizer::sanitize(std::path::Path::new(&path)), unloaded_file(module, &path, file, fatal)))
        });
        // a registry that a file imports is no business of ours when the file it comes from does not make it a category
        let found: Vec<(String, UnloadedFile)> = found
            .into_iter()
            .map(|(path, mut file)| {
                for source in std::mem::take(&mut file.imported) {
                    if !is_plain_registry(session, &path, &source) {
                        file.opaque = true;
                    }
                }
                (path, file)
            })
            .collect();
        let store = &mut session.sync_odoo.unloaded_keys;
        store.files.retain(|_, file| !names.contains(&file.module));
        store.files.extend(found);
        store.generation += 1;
    }

    /// The names of the modules of the index that are not loaded
    fn unloaded_modules(session: &SessionInfo) -> Vec<String> {
        let (Some(index), Some(addons)) = (session.sync_odoo.module_index.as_ref(), session.sync_odoo.addons_namespace()) else { return vec![] };
        index.iter().map(|entry| entry.name.clone()).filter(|name| !crate::core::odoo::SyncOdoo::is_module_loaded(session, addons, name)).collect()
    }

    /// A file of the module of the index that holds `path` changed on the disk: its keys are read again, if they were read
    pub fn refresh_path(session: &mut SessionInfo, path: &std::path::Path) {
        if !session.sync_odoo.unloaded_keys.scanned {
            return;
        }
        let Some(name) = session.sync_odoo.module_index.as_ref().and_then(|index| index.module_of_path(path)).map(|entry| entry.name.clone()) else { return };
        UnloadedKeys::read(session, &[name]);
    }

    fn lookup(&self, session: &SessionInfo, category: &str, key: &str, suffix: bool) -> Known {
        let ending = format!(".{key}");
        let mut state = Known::Unknown;
        for file in self.files.values().filter(|file| session.sync_odoo.modules.get(file.module.as_str()).and_then(|m| m.upgrade(session.st())).is_none()) {
            if file.keys.iter().any(|(c, k)| c == category && if suffix { k.ends_with(&ending) } else { k == key }) {
                return Known::Known;
            }
            if file.opaque || file.open.iter().any(|c| c == category) {
                state = Known::CannotTell;
            }
        }
        state
    }
}

/// Whether some module registers `key` in `category`, or (with `suffix`) a key that ends in `.key`. The files of the
/// modules that are not loaded are read at the first key that the loaded ones do not have.
pub fn is_known(session: &mut SessionInfo, category: &str, key: &str, suffix: bool) -> Known {
    let state = known_now(session, category, key, suffix);
    if state != Known::Unknown || session.sync_odoo.module_index.is_none() || session.sync_odoo.unloaded_keys.scanned {
        return state;
    }
    let names = UnloadedKeys::unloaded_modules(session);
    UnloadedKeys::read(session, &names);
    session.sync_odoo.unloaded_keys.scanned = true;
    known_now(session, category, key, suffix)
}

/// The keys of a category that some module registers, for the names a report proposes
pub fn key_names(session: &SessionInfo, category: &str) -> Vec<String> {
    let mut names: Vec<String> = session.sync_odoo.js_registry.keys(session, category, Scope::Anywhere, true).iter().map(|found| found.record.key.to_string()).collect();
    for file in session.sync_odoo.unloaded_keys.files.values().filter(|file| session.sync_odoo.modules.get(file.module.as_str()).and_then(|m| m.upgrade(session.st())).is_none()) {
        names.extend(file.keys.iter().filter(|(c, _)| c == category).map(|(_, k)| k.to_string()));
    }
    names.sort();
    names.dedup();
    names
}

/// [`is_known`] without reading anything
pub fn known_now(session: &SessionInfo, category: &str, key: &str, suffix: bool) -> Known {
    // the answer is the same while the registrations, the keys of the unloaded modules and the loaded modules are the same
    let stamp = (session.sync_odoo.js_registry.generation(), session.sync_odoo.unloaded_keys.generation, session.sync_odoo.unloaded_keys.scanned, session.sync_odoo.modules.len());
    let memo = session.sync_odoo.key_users.memo.clone();
    let id = (y(category), y(key), suffix);
    if let Ok(mut memo) = memo.lock() {
        if memo.0 != stamp {
            memo.0 = stamp;
            memo.1.clear();
        } else if let Some(state) = memo.1.get(&id) {
            return *state;
        }
    }
    let state = known_uncached(session, category, key, suffix);
    if let Ok(mut memo) = memo.lock() && memo.0 == stamp {
        memo.1.insert(id, state);
    }
    state
}

fn known_uncached(session: &SessionInfo, category: &str, key: &str, suffix: bool) -> Known {
    let mgr = &session.sync_odoo.js_registry;
    let registered = if suffix {
        let ending = format!(".{key}");
        mgr.keys(session, category, Scope::Anywhere, true).iter().any(|found| found.record.key.ends_with(&ending))
    } else {
        !mgr.adds(session, category, key, Scope::Anywhere).is_empty()
    };
    if registered {
        return Known::Known;
    }
    if mgr.is_open(session, category, Scope::Anywhere) {
        return Known::CannotTell;
    }
    session.sync_odoo.unloaded_keys.lookup(session, category, key, suffix)
}

/// The files that were validated against a key, so that a change of the registrations validates again those whose answer
/// changed (F-4), and nothing else
#[derive(Debug, Default)]
pub struct KeyUsers {
    /// `(registry generation, store generation)` at the last check
    stamp: (u64, u64),
    /// `(category, key, suffix)`
    uses: HashMap<(OYarn, OYarn, bool), KeyUse>,
    /// The answers of [`known_now`] for one state of the registry
    memo: std::sync::Arc<std::sync::Mutex<(MemoStamp, KnownMemo)>>,
}

/// `memo` is not shared with the copy: it starts with an empty one.
impl Clone for KeyUsers {
    fn clone(&self) -> Self {
        let Self { stamp, uses, memo: _ } = self;
        Self { stamp: *stamp, uses: uses.clone(), memo: Default::default() }
    }
}

type MemoStamp = (u64, u64, bool, usize);
type KnownMemo = HashMap<(OYarn, OYarn, bool), Known>;

#[derive(Debug, Clone)]
struct KeyUse {
    /// The answer was `Unknown` when the key was first looked up, or the last time it was found changed
    unknown: bool,
    users: crate::weak_collections::WeakSet<crate::core::symbols::symbol_keys::SymbolKey>,
}

impl KeyUsers {
    /// `user` was validated against the key, which was found `state`
    pub fn note(&mut self, category: &str, key: &str, suffix: bool, state: Known, user: crate::core::symbols::symbol_keys::SymbolKey) {
        let entry = self.uses.entry((y(category), y(key), suffix)).or_insert_with(|| KeyUse { unknown: state == Known::Unknown, users: Default::default() });
        entry.users.insert(user);
    }

    /// The files validated against a key whose answer changed since the last check
    pub fn changed(&mut self, session: &SessionInfo) -> Vec<crate::core::symbols::symbol_keys::SymbolKey> {
        let stamp = (session.sync_odoo.js_registry.generation(), session.sync_odoo.unloaded_keys.generation);
        if stamp == self.stamp {
            return vec![];
        }
        self.stamp = stamp;
        let mut out = vec![];
        for ((category, key, suffix), entry) in self.uses.iter_mut() {
            let unknown = known_now(session, category, key, *suffix) == Known::Unknown;
            if unknown != entry.unknown {
                entry.unknown = unknown;
                out.extend(entry.users.iter_valid(session.st()));
            }
        }
        out
    }
}

/// A file of the tests of a module
pub fn is_test_path(path: &str) -> bool {
    path.contains("/static/tests/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc::allocator::Allocator;
    use oxc::parser::Parser;
    use oxc::span::SourceType;

    const HEAD: &str = "import { registry } from \"@web/core/registry\";\nimport { useService } from \"@web/core/utils/hooks\";\nimport { other } from \"@mod/other\";\nimport { shared } from \"./shared\";\n";

    #[test]
    fn a_copy_of_the_key_users_shares_no_memo() {
        let one = KeyUsers::default();
        assert!(!std::sync::Arc::ptr_eq(&one.memo, &one.clone().memo));
    }

    fn imports_of(src: &str) -> HashMap<String, ImportSource> {
        let allocator = Allocator::default();
        let ret = Parser::new(&allocator, src, SourceType::mjs()).parse();
        let mut map = HashMap::default();
        for entry in ret.module_record.import_entries.iter() {
            let oxc::syntax::module_record::ImportImportName::Name(name) = &entry.import_name else { continue };
            map.insert(
                entry.local_name.name.as_str().to_string(),
                ImportSource { specifier: entry.module_request.name.as_str().to_string(), kind: JsImportKind::Named(name.name.as_str().to_string()) },
            );
        }
        map
    }

    fn run(body: &str) -> (String, JsRegistryFile) {
        let src = format!("{HEAD}{body}");
        let allocator = Allocator::default();
        let ret = Parser::new(&allocator, &src, SourceType::mjs()).parse();
        let program = allocator.alloc(ret.program);
        let mut exports = HashMap::default();
        exports.insert("alpha".to_string(), JsExportKind::Named);
        let file = extract(program, &src, &exports, &imports_of(&src));
        (src, file)
    }

    /// `category:key:op` per record, the key read back from its range
    fn shape(body: &str) -> Vec<String> {
        let (src, file) = run(body);
        file.records.iter().map(|r| {
            let path = match &r.category {
                CategoryRef::Path(p) => p.as_str().replace(SEP, "/"),
                CategoryRef::Imported(i) => format!("<{}>{}", i.source.specifier, i.sub.as_str().replace(SEP, "/")),
            };
            let op = match r.op {
                JsKeyOp::Add { force: true } => "add!",
                JsKeyOp::Add { .. } => "add",
                JsKeyOp::ComputedAdd => "computed",
                JsKeyOp::Remove => "remove",
                JsKeyOp::Read => "read",
                JsKeyOp::UseService => "use",
                JsKeyOp::Dependency => "dep",
                JsKeyOp::ServiceMember => "member",
            };
            let text = &src[r.range.start().to_usize()..r.range.end().to_usize()];
            if r.op != JsKeyOp::ComputedAdd {
                assert_eq!(text, r.key.as_str(), "the range of {path}:{op}");
            }
            format!("{path}:{}:{op}", r.key)
        }).collect()
    }

    #[test]
    fn add_in_every_spelling_of_the_key() {
        assert_eq!(shape("registry.category(\"fields\").add(\"a\", x);\nregistry.category('fields').add('b', x);\nregistry.category(`fields`).add(`c`, x);"),
            ["fields:a:add", "fields:b:add", "fields:c:add"]);
    }

    #[test]
    fn a_template_literal_with_a_substitution_is_not_a_key() {
        assert_eq!(shape("registry.category(\"fields\").add(`a${x}`, v);"), ["fields::computed"]);
    }

    #[test]
    fn nested_categories_join_with_a_separator_not_a_slash() {
        assert_eq!(shape("registry.category(\"discuss.call/actions\").category(\"sub\").add(\"k\", v);"), ["discuss.call/actions/sub:k:add"]);
        let (_, file) = run("registry.category(\"a\").category(\"b\").add(\"k\", v);");
        assert_eq!(file.records[0].category, CategoryRef::Path(y("a\u{1f}b")));
    }

    #[test]
    fn chained_adds_each_once() {
        assert_eq!(shape("registry.category(\"s\").add(\"a\", x).add(\"b\", y).add(\"c\", z);"), ["s:a:add", "s:b:add", "s:c:add"]);
    }

    #[test]
    fn force_remove_get_and_contains() {
        assert_eq!(shape("const r = registry.category(\"s\");\nr.add(\"a\", x, { force: true });\nr.add(\"b\", x, { force: false });\nr.add(\"c\", x, {});\nr.remove(\"a\");\nr.get(\"a\");\nr.contains(\"a\");"),
            ["s:a:add!", "s:b:add", "s:c:add", "s:a:remove", "s:a:read", "s:a:read"]);
    }

    #[test]
    fn a_constant_of_the_module_a_local_constant_and_a_hiding_parameter() {
        let body = "const top = registry.category(\"s\");\nfunction f() { const local = registry.category(\"l\"); local.add(\"a\", x); top.add(\"b\", x); }\nfunction g(top) { top.add(\"c\", x); }\nfunction h() { const top = make(); top.add(\"d\", x); }\ntop.add(\"e\", x);";
        assert_eq!(shape(body), ["l:a:add", "s:b:add", "s:e:add"]);
    }

    #[test]
    fn a_constant_declared_after_its_use_in_a_function_is_found() {
        assert_eq!(shape("function f() { late.add(\"a\", x); }\nconst late = registry.category(\"s\");"), ["s:a:add"]);
    }

    #[test]
    fn a_category_constant_through_another_constant() {
        assert_eq!(shape("const a = registry.category(\"p\");\nconst b = a.category(\"q\");\nb.add(\"k\", v);"), ["p/q:k:add"]);
    }

    #[test]
    fn an_imported_constant_is_kept_for_a_later_resolution() {
        let (_, file) = run("other.add(\"k\", v);\nother.category(\"sub\").get(\"j\");");
        assert_eq!(file.records.len(), 2);
        let CategoryRef::Imported(first) = &file.records[0].category else { panic!("{:?}", file.records[0]) };
        assert_eq!((first.source.specifier.as_str(), first.sub.as_str()), ("@mod/other", ""));
        let CategoryRef::Imported(second) = &file.records[1].category else { panic!() };
        assert_eq!(second.sub.as_str(), "sub");
    }

    #[test]
    fn module_level_constants_that_hold_a_category_are_listed() {
        let (_, file) = run("export const fieldRegistry = registry.category(\"fields\");\nconst nope = 3;\nconst deeper = fieldRegistry.category(\"x\");");
        let names: Vec<_> = file.constants.iter().map(|(n, c)| (n.to_string(), c.clone())).collect();
        assert_eq!(names, [("fieldRegistry".to_string(), CategoryRef::Path(y("fields"))), ("deeper".to_string(), CategoryRef::Path(y("fields\u{1f}x")))]);
    }

    #[test]
    fn a_key_that_is_a_string_constant_of_the_module_points_at_the_constant() {
        let (src, file) = run("const NAME = \"named\";\nregistry.category(\"s\").add(NAME, v);");
        assert_eq!(file.records.len(), 1);
        let range = file.records[0].range;
        assert_eq!(&src[range.start().to_usize()..range.end().to_usize()], "named");
        assert!(src[..range.start().to_usize()].ends_with("NAME = \""));
    }

    #[test]
    fn computed_keys_keep_the_category_only() {
        assert_eq!(shape("registry.category(\"s\").add(compute(), v);\nfor (const n of names) { registry.category(\"s\").add(n, v); }\nregistry.category(\"s\").add(X.id, v);"),
            ["s::computed", "s::computed", "s::computed"]);
    }

    #[test]
    fn a_category_from_a_call_or_a_variable_is_ignored() {
        assert_eq!(shape("let reg = registry.category(\"s\");\nreg.add(\"a\", x);\nregistry.category(name()).add(\"b\", x);\nregistry.category(NAME).add(\"c\", x);"), Vec::<String>::new());
    }

    #[test]
    fn a_registry_that_is_not_the_registry_of_web_is_ignored() {
        assert_eq!(shape("const own = new Registry();\nown.add(\"a\", x);\nunknown.add(\"b\", x);\nnot.registry.category(\"s\").add(\"c\", x);"), Vec::<String>::new());
        // `registry` that is not imported from `.../registry`
        let src = "const registry = makeIt();\nregistry.category(\"s\").add(\"a\", x);";
        let allocator = Allocator::default();
        let ret = Parser::new(&allocator, src, SourceType::mjs()).parse();
        let program = allocator.alloc(ret.program);
        assert!(extract(program, src, &HashMap::default(), &HashMap::default()).records.is_empty());
    }

    #[test]
    fn a_library_import_is_no_registry_constant() {
        let src = "import { thing } from \"@odoo/owl\";\nimport { npm } from \"lodash\";\nthing.get(\"a\");\nnpm.get(\"b\");";
        let allocator = Allocator::default();
        let ret = Parser::new(&allocator, src, SourceType::mjs()).parse();
        let program = allocator.alloc(ret.program);
        let file = extract(program, src, &HashMap::default(), &imports_of(src));
        assert!(file.records.is_empty(), "{:?}", file.records);
    }

    #[test]
    fn services_are_used_in_every_form() {
        assert_eq!(shape("useService(\"a\");\nuseService('b');\nuseService(`c`);\nuseService(name);\nuseService(\"d\", extra);"), ["services:a:use", "services:b:use", "services:c:use", "services:d:use"]);
        assert_eq!(shape("getService(\"a\");"), ["services:a:member"]);
        assert_eq!(shape("this.env.services.a; env.services.b; env.services[\"c\"]; this.services.d; this.services[\"e\"];"),
            ["services:a:member", "services:b:member", "services:c:member", "services:d:member", "services:e:member"]);
    }

    #[test]
    fn services_of_something_else_and_destructuring_are_ignored() {
        assert_eq!(shape("other.services.a; services.b; this.env.services[name]; const { c } = env.services; start(env, { d });"), Vec::<String>::new());
    }

    #[test]
    fn dependencies_only_in_an_object_that_has_start() {
        assert_eq!(shape("const s = { dependencies: [\"a\", \"b\"], start() {} };\nconst t = { start: () => 1, dependencies: [\"c\"] };\nconst u = { dependencies: [\"d\"] };\nclass P { static dependencies = [\"e\"]; }"),
            ["services:a:dep", "services:b:dep", "services:c:dep"]);
    }

    #[test]
    fn the_lists_of_services() {
        assert_eq!(shape("const o = { services: [\"a\"] };\nclass C { static services = [\"b\"]; services = [\"nope\"]; }\nC.services = [\"c\"];\nD.other = [\"nope\"];"),
            ["services:a:use", "services:b:use", "services:c:use"]);
    }

    #[test]
    fn helper_functions_with_a_string_are_not_keys() {
        assert_eq!(shape("registerTour(\"a\", {});\nregistry.category(\"s\").add(\"k\", v);"), ["s:k:add"]);
    }

    #[test]
    fn the_value_comes_from_the_object_or_the_constant() {
        let (_, file) = run("class Badge {}\nexport const alpha = { component: Badge, supportedTypes: [\"char\", \"text\"] };\nregistry.category(\"fields\").add(\"x\", alpha);\nregistry.category(\"fields\").add(\"y\", { component: Badge, supportedTypes: [\"float\"] });\nregistry.category(\"fields\").add(\"z\", other);\nregistry.category(\"fields\").add(\"w\", call());");
        let value = |i: usize| file.records[i].value.as_deref().cloned();
        let x = value(0).unwrap();
        assert_eq!((x.name.as_deref(), x.component.as_deref(), x.supported_types.iter().map(|t| t.as_str()).collect::<Vec<_>>()), (Some("alpha"), Some("Badge"), vec!["char", "text"]));
        assert_eq!(x.export, Some(JsExportKind::Named));
        let y = value(1).unwrap();
        assert_eq!((y.name, y.component.as_deref(), y.supported_types.len()), (None, Some("Badge"), 1));
        let z = value(2).unwrap();
        assert_eq!(z.import.map(|i| i.specifier), Some("@mod/other".to_string()));
        assert!(value(3).is_none());
    }

    #[test]
    fn a_class_value_has_its_static_supported_types() {
        let (_, file) = run("class CharField { static supportedTypes = [\"char\"]; }\nregistry.category(\"fields\").add(\"char\", CharField);");
        let value = file.records[0].value.as_ref().unwrap();
        assert_eq!((value.component.as_deref(), value.supported_types.len()), (Some("CharField"), 1));
    }

    #[test]
    fn a_file_without_the_words_gives_nothing() {
        let src = "const a = 1; export function f() { return a; }";
        let allocator = Allocator::default();
        let ret = Parser::new(&allocator, src, SourceType::mjs()).parse();
        let program = allocator.alloc(ret.program);
        let file = extract(program, src, &HashMap::default(), &HashMap::default());
        assert!(file.records.is_empty() && file.constants.is_empty());
    }

    fn file_of(src: &str) -> JsRegistryFile {
        run(src).1
    }

    #[test]
    fn a_local_of_a_block_a_loop_or_a_catch_hides_the_constant_of_the_module() {
        let src = "const fieldRegistry = registry.category(\"fields\");\n{ const fieldRegistry = new Map(); fieldRegistry.get(\"in_block\"); }\nfor (const fieldRegistry of [m]) { fieldRegistry.get(\"in_loop\"); }\ntry { f(); } catch (fieldRegistry) { fieldRegistry.get(\"in_catch\"); }\nfieldRegistry.get(\"real\");\n";
        let keys: Vec<String> = file_of(src).records.iter().map(|r| r.key.to_string()).collect();
        assert_eq!(keys, ["real"]);
    }

    #[test]
    fn this_services_is_no_service_when_the_file_gives_it_a_value_of_its_own() {
        let own = "class A { setup() { this.services = { ui: 1 }; this.services.ui; } }";
        assert!(file_of(own).records.iter().all(|r| r.op != JsKeyOp::ServiceMember));
        let env = "class A { setup() { this.services = this.env.services; this.services.ui; this.env.services.orm; } }";
        let keys: Vec<String> = file_of(env).records.iter().filter(|r| r.op == JsKeyOp::ServiceMember).map(|r| r.key.to_string()).collect();
        assert_eq!(keys, ["ui", "orm"]);
    }

    #[test]
    fn a_plugin_wrapper_names_the_plugin_and_what_it_redefines() {
        let src = "import { UIPlugin } from \"@web/core/ui/ui_plugin\";\nconst uiService = { start() {\n const plugin = usePlugin(UIPlugin);\n const service = Object.create(plugin);\n Object.defineProperty(service, \"isSmall\", { get() { return 1; } });\n service.activate = plugin.activate.bind(plugin);\n service.toString = () => \"ui\";\n if (service.size == 1) {}\n return service; } };\nregistry.category(\"services\").add(\"ui\", uiService);\n";
        let file = file_of(src);
        assert_eq!(file.wrappers.len(), 1, "{:?}", file.wrappers);
        let wrapper = &file.wrappers[0];
        assert_eq!(wrapper.plugin.as_str(), "UIPlugin");
        assert_eq!(wrapper.names.iter().map(|n| n.as_str()).collect::<Vec<_>>(), ["activate", "isSmall"]);
        assert!(wrapper.import.is_some());
        let inline = "registry.category(\"services\").add(\"orm\", { start() { const orm = Object.create(usePlugin(ORM)); orm.toString = () => \"orm\"; return orm; } });";
        assert_eq!(file_of(inline).wrappers.len(), 1);
        assert!(file_of(inline).wrappers[0].names.is_empty());
    }

    #[test]
    fn the_index_replaces_a_file_and_forgets_it() {
        let mut mgr = JsRegistryMgr::default();
        mgr.index_file("/m/a.js", file_of("registry.category(\"s\").add(\"a\", x);\nregistry.category(\"s\").add(\"b\", x);"));
        assert_eq!(mgr.records_in_file("/m/a.js").count(), 2);
        mgr.index_file("/m/a.js", file_of("registry.category(\"s\").add(\"c\", x);"));
        let keys: Vec<_> = mgr.records_in_file("/m/a.js").map(|r| r.key.to_string()).collect();
        assert_eq!(keys, ["c"]);
        assert!(!mgr.by_key.contains_key("a"));
        mgr.forget_file("/m/a.js");
        assert_eq!(mgr.records.len(), 0);
        assert!(mgr.by_category.is_empty() && mgr.by_key.is_empty() && mgr.by_path.is_empty());
    }

    #[test]
    fn the_generation_moves_with_the_facts_not_with_the_positions() {
        let mut mgr = JsRegistryMgr::default();
        let body = "registry.category(\"s\").add(\"a\", x);";
        mgr.index_file("/m/a.js", file_of(body));
        let first = mgr.generation();
        assert!(first > 0);
        mgr.index_file("/m/a.js", file_of(&format!("// a line above\n{body}")));
        assert_eq!(mgr.generation(), first, "a position is not a fact");
        mgr.index_file("/m/a.js", file_of("registry.category(\"s\").add(\"b\", x);"));
        assert!(mgr.generation() > first);
        let second = mgr.generation();
        mgr.index_file("/m/b.js", file_of("useService(\"a\");"));
        assert_eq!(mgr.generation(), second, "a use is not a registration");
        mgr.forget_file("/m/a.js");
        assert!(mgr.generation() > second);
    }

    #[test]
    fn a_kept_file_moves_its_records_with_the_text() {
        let mut mgr = JsRegistryMgr::default();
        let body = "registry.category(\"s\").add(\"a\", x);\nregistry.category(\"s\").add(\"b\", x);\n";
        let good = format!("{HEAD}{body}");
        mgr.index_file("/m/a.js", file_of(body));
        let edited = format!("{HEAD}const one = 1;\nconst two = \"日本😀\";\n{body}foo(\n");
        mgr.keep_file("/m/a.js", Some(&good), &edited);
        for record in mgr.records_in_file("/m/a.js") {
            assert_eq!(&edited[record.range.start().to_usize()..record.range.end().to_usize()], record.key.as_str());
        }
        assert_eq!(mgr.records_in_file("/m/a.js").count(), 2);
        // the key is being edited: the record stays, the last good one, without a place, and the declarations see no change
        let generation = mgr.generation();
        let without = edited.replace("\"b\"", "\"c\"");
        mgr.keep_file("/m/a.js", Some(&edited), &without);
        assert_eq!(mgr.records_in_file("/m/a.js").map(|r| r.key.to_string()).collect::<Vec<_>>(), ["a"]);
        assert!(mgr.by_key.contains_key("b"));
        assert_eq!(mgr.generation(), generation);
        // typed back: found again at its place
        mgr.keep_file("/m/a.js", Some(&without), &edited);
        assert_eq!(mgr.records_in_file("/m/a.js").map(|r| r.key.to_string()).collect::<Vec<_>>(), ["a", "b"]);
        for record in mgr.records_in_file("/m/a.js") {
            assert_eq!(&edited[record.range.start().to_usize()..record.range.end().to_usize()], record.key.as_str());
        }
    }

    #[test]
    fn a_record_is_found_at_either_end_of_its_key() {
        let mut mgr = JsRegistryMgr::default();
        let src = format!("{HEAD}registry.category(\"s\").add(\"abc\", x);");
        mgr.index_file("/m/a.js", file_of("registry.category(\"s\").add(\"abc\", x);"));
        let at = src.find("abc").unwrap();
        assert!(mgr.record_at("/m/a.js", at).is_some());
        assert!(mgr.record_at("/m/a.js", at + 3).is_some());
        assert!(mgr.record_at("/m/a.js", at + 4).is_none());
        assert!(mgr.record_at("/m/a.js", at - 2).is_none());
    }

    /// The measurements of docs/work/js-impl/C-index.md: `COMMUNITY_PATH=<odoo> cargo test --lib measure_odoo_tree -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn measure_odoo_tree() {
        use std::time::{Duration, Instant};
        let root = std::path::PathBuf::from(std::env::var("COMMUNITY_PATH").expect("COMMUNITY_PATH"));
        let mut files = vec![];
        let mut stack = vec![root.join("addons"), root.join("odoo").join("addons")];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
                if path.is_dir() {
                    if name != "node_modules" && name != "lib" && name != "i18n" { stack.push(path); }
                } else if (name.ends_with(".js") || name.ends_with(".ts")) && path.to_string_lossy().contains("/static/") {
                    files.push(path);
                }
            }
        }
        files.sort();
        let (mut parse_time, mut extract_time, mut filtered_time, mut extracted_files, mut slowest) = (Duration::ZERO, Duration::ZERO, Duration::ZERO, 0usize, Duration::ZERO);
        let mut mgr = JsRegistryMgr::default();
        let mut skipped = 0usize;
        let mut total_bytes = 0usize;
        let mut src = std::collections::BTreeMap::<&str, usize>::new();
        let mut distinct: HashSet<(String, String)> = HashSet::default();
        let mut categories: HashSet<String> = HashSet::default();
        let mut sizes = vec![];
        for path in &files {
            let Ok(text) = std::fs::read_to_string(path) else { continue };
            let path_text = path.to_string_lossy().to_string();
            total_bytes += text.len();
            let started = Instant::now();
            let allocator = Allocator::default();
            let source_type = SourceType::from_path(path).unwrap_or_default();
            let ret = Parser::new(&allocator, &text, source_type).parse();
            parse_time += started.elapsed();
            let mut imports = HashMap::default();
            for entry in ret.module_record.import_entries.iter() {
                let oxc::syntax::module_record::ImportImportName::Name(name) = &entry.import_name else { continue };
                imports.insert(entry.local_name.name.as_str().to_string(), ImportSource { specifier: entry.module_request.name.as_str().to_string(), kind: JsImportKind::Named(name.name.as_str().to_string()) });
            }
            let program = allocator.alloc(ret.program);
            let started = Instant::now();
            let file = extract(program, &text, &HashMap::default(), &imports);
            let took = started.elapsed();
            if NEEDLES.iter().any(|n| text.contains(n)) { extract_time += took; extracted_files += 1; slowest = slowest.max(took); } else { filtered_time += took; skipped += 1; }
            if path_text.contains("/static/src/") {
                for record in &file.records {
                    if matches!(record.category, CategoryRef::Imported(_)) { *src.entry(match record.op { JsKeyOp::Add { .. } | JsKeyOp::ComputedAdd => "imported: add", _ => "imported: get/contains/remove" }).or_default() += 1; }
                    let op = match record.op { JsKeyOp::Add { .. } => "add literal", JsKeyOp::ComputedAdd => "add computed", JsKeyOp::Remove | JsKeyOp::Read => "get/contains/remove", JsKeyOp::UseService => "useService + lists", JsKeyOp::Dependency => "dependencies", JsKeyOp::ServiceMember => "services.x / getService" };
                    *src.entry(op).or_default() += 1;
                    if let (JsKeyOp::Add { .. }, CategoryRef::Path(c)) = (record.op, &record.category) { distinct.insert((c.to_string(), record.key.to_string())); categories.insert(c.to_string()); }
                }
            }
            sizes.push((path_text.clone(), file.records.len()));
            mgr.index_file(&path_text, file);
        }
        let stats = mgr.stats();
        println!("files {} ({} MB of text), with a needle {}, without {}", files.len(), total_bytes / 1_000_000, extracted_files, skipped);
        println!("parse only {parse_time:?}; extract (files with a needle) {extract_time:?}, slowest {slowest:?}; extract (no needle) {filtered_time:?}");
        println!("records {} in {} files, imported category {}, bytes {} ({:.2} MB)", stats.records, stats.files, stats.imported, stats.bytes, stats.bytes as f64 / 1e6);
        println!("by op (add, computed, remove, read, use, dep, member): {:?}", stats.by_op);
        println!("static/src only: {src:?}");
        println!("static/src distinct (category, key) of literal adds in a path category: {}, category paths: {}", distinct.len(), categories.len());
        sizes.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        println!("most records in a file: {:?}", &sizes[..5.min(sizes.len())]);
    }
}
