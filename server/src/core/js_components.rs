//! The props and the components of the classes of the JS files (docs/work/js-impl/DESIGN-FG.md, G-1), for the checks of the
//! templates (OLS05081 to OLS05084, [`crate::features::template_checks`]).
//!
//! [`extract`] reads, per file and in the parse workers, what the checks need: per class its `props`, `defaultProps` and
//! `components` as the module writes them, the assignments after the class (`X.props = {..}`, `X.components.K = Y`,
//! `Object.assign(X.components, {..})`), the patches that give a class props or components, and what changes the props from
//! outside. [`JsComponentMgr`] keeps the records and answers what they mean together: the chain of a class, its props, its
//! components. Whatever is not understood sets `complete` to false and the checks stay silent: a report is made only from what is
//! read in full.

use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use oxc::ast::ast::{
    ArrayExpressionElement, AssignmentTarget, ClassElement, Declaration, Expression, ExportDefaultDeclarationKind, ObjectExpression,
    ObjectPropertyKind, Program, PropertyKey, Statement,
};
use oxc::ast_visit::{walk, Visit};

use crate::core::js_arch_builder::{ImportSource, JsExportKind, JsImportKind};
use crate::core::js_import_graph::resolve_import_specifier;
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet};

/// How many classes of a chain, and how many nested spreads, are followed
const MAX_DEPTH: usize = 16;

/// An entry of the props or of the components of a class
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Entry {
    /// `name: ...` or a name of a list. `value` is the name that the value of a component is, `Child` of `{ Alias: Child }`
    Key { name: String, required2: bool, required3: bool, value: Option<String> },
    /// `...name`: a constant of the file, or an import
    SpreadConst(String),
    /// `...Class.props`, `...Class.components`
    SpreadMember(String, String),
}

/// A map or a list as the module writes it
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Spec {
    pub entries: Vec<Entry>,
    /// Something in it is not understood
    pub unreadable: bool,
    /// Any name is a prop: `"*"`, `useProps()` without an argument
    pub star: bool,
    /// A list of strings
    pub list: bool,
}

/// The class that a patch, an assignment or a call names: of the file, or imported
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub name: String,
    pub import: Option<ImportSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ModKind {
    /// Props that a patch or an assignment adds to a class of another file
    Props(Spec),
    /// Components that a patch or an assignment adds to a class of another file
    Components(Spec),
    /// The props of the class are changed in a way that is not read
    Mutates,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Modifier {
    pub target: Target,
    pub kind: ModKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClassFacts {
    pub name: String,
    pub export: JsExportKind,
    pub template: Option<String>,
    pub super_local: Option<String>,
    pub super_import: Option<ImportSource>,
    /// The class extends what is no plain name
    pub opaque_super: bool,
    pub props: Option<Spec>,
    pub default_props: Option<Spec>,
    pub components: Option<Spec>,
    /// `X.components.K = Y` and `Object.assign(X.components, {..})`
    pub extra_components: Vec<Entry>,
    /// The props are changed in a way that is not read (`X.props.push(..)`, `Object.assign(X, ..)`)
    pub mutated: bool,
    /// The class reads `this.constructor.components`: its components are not the ones it declares
    pub constructor_components: bool,
    /// The class gives `this` any name: `Object.assign(this, ..)`
    pub assigns_this: bool,
}

#[derive(Debug, Clone, Default)]
pub struct JsComponentFile {
    /// The text does not parse: nothing is said of what is in it
    pub broken: bool,
    pub text_hash: u64,
    /// What the checks read of the file but its words
    pub facts_hash: u64,
    pub imports: HashMap<String, ImportSource>,
    pub classes: Vec<ClassFacts>,
    /// The constants of the file that are objects or lists
    pub consts: HashMap<String, Spec>,
    pub modifiers: Vec<Modifier>,
}

impl JsComponentFile {
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty() && self.modifiers.is_empty() && self.consts.is_empty()
    }
}

fn key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(ident) => Some(ident.name.to_string()),
        PropertyKey::StringLiteral(lit) => lit.value.as_str().map(str::to_string),
        _ => None,
    }
}

fn hash_of(text: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Read the value `expr` of a `props`, `defaultProps` or `components` into a spec
fn read_spec(expr: &Expression<'_>, source: &str) -> Spec {
    let mut spec = Spec::default();
    match expr.without_parentheses() {
        Expression::ObjectExpression(object) => read_object(object, source, &mut spec),
        Expression::ArrayExpression(array) => {
            spec.list = true;
            for element in &array.elements {
                match element {
                    ArrayExpressionElement::StringLiteral(text) => {
                        let Some(text) = text.value.as_str() else {
                            spec.unreadable = true;
                            continue;
                        };
                        if text == "*" {
                            spec.star = true;
                        } else {
                            let (name, optional) = text.strip_suffix('?').map_or((text, false), |name| (name, true));
                            spec.entries.push(Entry::Key { name: name.to_string(), required2: !optional, required3: !optional, value: None });
                        }
                    }
                    _ => spec.unreadable = true,
                }
            }
        }
        Expression::Identifier(name) => spec.entries.push(Entry::SpreadConst(name.name.to_string())),
        Expression::StaticMemberExpression(member) => match &member.object {
            Expression::Identifier(class) => spec.entries.push(Entry::SpreadMember(class.name.to_string(), member.property.name.to_string())),
            _ => spec.unreadable = true,
        },
        _ => spec.unreadable = true,
    }
    spec
}

fn read_object(object: &ObjectExpression<'_>, source: &str, spec: &mut Spec) {
    for property in &object.properties {
        match property {
            ObjectPropertyKind::ObjectProperty(property) => {
                let Some(name) = key_name(&property.key) else {
                    spec.unreadable = true;
                    continue;
                };
                if name == "*" {
                    spec.star = true;
                    continue;
                }
                let (name, key_optional) = name.strip_suffix('?').map_or((name.clone(), false), |stripped| (stripped.to_string(), true));
                let value = property.value.without_parentheses();
                let required2 = !key_optional
                    && match value {
                        Expression::ObjectExpression(object) => !object.properties.iter().any(|inner| match inner {
                            ObjectPropertyKind::ObjectProperty(inner) => {
                                key_name(&inner.key).as_deref() == Some("optional")
                                    && !matches!(inner.value.without_parentheses(), Expression::BooleanLiteral(flag) if !flag.value)
                            }
                            ObjectPropertyKind::SpreadProperty(_) => true,
                        }),
                        _ => true,
                    };
                let text = source.get(property.value.span().start as usize..property.value.span().end as usize).unwrap_or_default().trim();
                let required3 = text.starts_with("t.") && !text.contains(".optional(");
                let value_name = match value {
                    Expression::Identifier(id) => Some(id.name.to_string()),
                    _ => None,
                };
                spec.entries.push(Entry::Key { name, required2, required3, value: value_name });
            }
            ObjectPropertyKind::SpreadProperty(spread) => match spread.argument.without_parentheses() {
                Expression::Identifier(name) => spec.entries.push(Entry::SpreadConst(name.name.to_string())),
                Expression::StaticMemberExpression(member) => match &member.object {
                    Expression::Identifier(class) => spec.entries.push(Entry::SpreadMember(class.name.to_string(), member.property.name.to_string())),
                    _ => spec.unreadable = true,
                },
                _ => spec.unreadable = true,
            },
        }
    }
}

use oxc::span::GetSpan;

/// `useProps(arg)` of a class: the spec, and `useProps.static(..)` and a call that is not read as unreadable
struct UsePropsFinder<'s> {
    source: &'s str,
    found: Option<Spec>,
}

impl<'a> Visit<'a> for UsePropsFinder<'_> {
    fn visit_call_expression(&mut self, call: &oxc::ast::ast::CallExpression<'a>) {
        match call.callee.without_parentheses() {
            Expression::Identifier(callee) if callee.name == "useProps" => {
                let spec = match call.arguments.first().and_then(|argument| argument.as_expression()) {
                    None => Spec { star: true, ..Spec::default() },
                    Some(argument) => read_spec(argument, self.source),
                };
                if self.found.is_some() {
                    // two declarations: not read
                    self.found = Some(Spec { unreadable: true, ..Spec::default() });
                } else {
                    self.found = Some(spec);
                }
            }
            Expression::StaticMemberExpression(member)
                if member.property.name == "static" && matches!(&member.object, Expression::Identifier(id) if id.name == "useProps") =>
            {
                self.found = Some(Spec { unreadable: true, ..Spec::default() });
            }
            _ => {}
        }
        walk::walk_call_expression(self, call);
    }
}

fn template_literal(expr: &Expression<'_>) -> Option<String> {
    match expr.without_parentheses() {
        Expression::StringLiteral(text) => text.value.as_str().map(str::to_string),
        Expression::TemplateLiteral(template) if template.expressions.is_empty() && template.quasis.len() == 1 => {
            template.quasis[0].value.cooked.as_ref().and_then(|cooked| cooked.as_str().map(str::to_string))
        }
        _ => None,
    }
}

/// The name of the class in `X`, `X.prototype`
fn identifier_of<'a>(expr: &'a Expression<'_>) -> Option<&'a str> {
    match expr.without_parentheses() {
        Expression::Identifier(id) => Some(id.name.as_str()),
        _ => None,
    }
}

/// `X.member` of an expression: `(X, member)`
fn static_member<'a>(expr: &'a Expression<'_>) -> Option<(&'a str, &'a str)> {
    match expr.without_parentheses() {
        Expression::StaticMemberExpression(member) => Some((identifier_of(&member.object)?, member.property.name.as_str())),
        _ => None,
    }
}

pub fn extract(program: &Program<'_>, source: &str, exports: &HashMap<String, JsExportKind>, imports: &HashMap<String, ImportSource>) -> JsComponentFile {
    let mut file = JsComponentFile { imports: imports.clone(), text_hash: hash_of(source), ..JsComponentFile::default() };
    // the classes of the top level
    for statement in &program.body {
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
        if let Some(class) = class && let Some(id) = &class.id {
            file.classes.push(read_class(class, id.name.as_str(), source, exports, imports));
        }
        let declaration = match statement {
            Statement::ExportDeclaration(export) => Some(&export.declaration),
            other => other.as_declaration(),
        };
        if let Some(Declaration::VariableDeclaration(variables)) = declaration {
            for variable in &variables.declarations {
                if let oxc::ast::ast::BindingPattern::BindingIdentifier(id) = &variable.id && let Some(init) = &variable.init {
                    let spec = match init.without_parentheses() {
                        Expression::ObjectExpression(_) | Expression::ArrayExpression(_) => read_spec(init, source),
                        _ => continue,
                    };
                    file.consts.insert(id.name.to_string(), spec);
                }
            }
        }
    }
    // what follows the classes: assignments, `Object.assign`, `patch`
    let patch_names: Vec<&str> = imports
        .iter()
        .filter(|(_, import)| import.specifier.ends_with("utils/patch") && import.kind == JsImportKind::Named("patch".to_string()))
        .map(|(local, _)| local.as_str())
        .collect();
    for statement in &program.body {
        let Statement::ExpressionStatement(statement) = statement else { continue };
        match statement.expression.without_parentheses() {
            Expression::AssignmentExpression(assignment) => read_assignment(&mut file, assignment, source),
            Expression::CallExpression(call) => read_call(&mut file, call, source, &patch_names),
            _ => {}
        }
    }
    file.facts_hash = facts_of(&file);
    file
}

fn read_class(class: &oxc::ast::ast::Class<'_>, name: &str, source: &str, exports: &HashMap<String, JsExportKind>, imports: &HashMap<String, ImportSource>) -> ClassFacts {
    let mut facts = ClassFacts {
        name: name.to_string(),
        export: exports.get(name).copied().unwrap_or(JsExportKind::None),
        template: None,
        super_local: None,
        super_import: None,
        opaque_super: false,
        props: None,
        default_props: None,
        components: None,
        extra_components: vec![],
        mutated: false,
        constructor_components: source.get(class.span.start as usize..class.span.end as usize).is_some_and(|text| text.contains("constructor.components")),
        assigns_this: source.get(class.span.start as usize..class.span.end as usize).is_some_and(|text| text.contains("Object.assign(this")),
    };
    match class.heritage.as_ref().map(|heritage| heritage.expression.without_parentheses()) {
        Some(Expression::Identifier(parent)) => match imports.get(parent.name.as_str()) {
            Some(import) => facts.super_import = Some(import.clone()),
            None => facts.super_local = Some(parent.name.to_string()),
        },
        Some(_) => facts.opaque_super = true,
        None => {}
    }
    for element in &class.body.body {
        let ClassElement::PropertyDefinition(property) = element else { continue };
        let (Some(key), Some(value)) = (key_name(&property.key), &property.value) else { continue };
        if property.r#static {
            match key.as_str() {
                "template" => facts.template = template_literal(value),
                "props" => facts.props = Some(read_spec(value, source)),
                "defaultProps" => facts.default_props = Some(read_spec(value, source)),
                "components" => facts.components = Some(read_spec(value, source)),
                _ => {}
            }
        }
    }
    // Owl 3: `props = useProps(..)`, in a field or in `setup`
    let mut finder = UsePropsFinder { source, found: None };
    finder.visit_class_body(&class.body);
    if finder.found.is_some() && facts.props.is_none() {
        facts.props = finder.found;
    }
    facts
}

fn is_assign_call(call: &oxc::ast::ast::CallExpression<'_>) -> bool {
    matches!(call.callee.without_parentheses(), Expression::StaticMemberExpression(member)
        if member.property.name == "assign" && matches!(&member.object, Expression::Identifier(id) if id.name == "Object"))
}

fn target_of(file: &JsComponentFile, name: &str) -> Target {
    Target { name: name.to_string(), import: file.imports.get(name).cloned() }
}

fn modify(file: &mut JsComponentFile, name: &str, kind: ModKind, class_part: impl FnOnce(&mut ClassFacts)) {
    if file.imports.contains_key(name) {
        let target = target_of(file, name);
        file.modifiers.push(Modifier { target, kind });
    } else if let Some(class) = file.classes.iter_mut().find(|class| class.name == name) {
        class_part(class);
    }
}

fn read_assignment(file: &mut JsComponentFile, assignment: &oxc::ast::ast::AssignmentExpression<'_>, source: &str) {
    let AssignmentTarget::StaticMemberExpression(member) = &assignment.left else { return };
    // `X.components.K = Y`
    if let Expression::StaticMemberExpression(inner) = member.object.without_parentheses()
        && let (Some(class), "components") = (identifier_of(&inner.object), inner.property.name.as_str())
    {
        let value = identifier_of(&assignment.right).map(str::to_string);
        let entry = Entry::Key { name: member.property.name.to_string(), required2: false, required3: false, value };
        let spec = Spec { entries: vec![entry.clone()], ..Spec::default() };
        let class = class.to_string();
        modify(file, &class, ModKind::Components(spec), |facts| facts.extra_components.push(entry));
        return;
    }
    // `X.props.K = ..`
    if let Expression::StaticMemberExpression(inner) = member.object.without_parentheses()
        && let (Some(class), "props") = (identifier_of(&inner.object), inner.property.name.as_str())
    {
        let class = class.to_string();
        modify(file, &class, ModKind::Mutates, |facts| facts.mutated = true);
        return;
    }
    let Some(class) = identifier_of(&member.object) else { return };
    let class = class.to_string();
    let spec = read_spec(&assignment.right, source);
    match member.property.name.as_str() {
        "props" => {
            let has = file.classes.iter().any(|facts| facts.name == class && facts.props.is_some());
            if has {
                modify(file, &class, ModKind::Mutates, |facts| facts.mutated = true);
            } else if file.imports.contains_key(&class) {
                modify(file, &class, ModKind::Mutates, |_| {});
            } else if let Some(facts) = file.classes.iter_mut().find(|facts| facts.name == class) {
                facts.props = Some(spec);
            }
        }
        "defaultProps" => {
            if let Some(facts) = file.classes.iter_mut().find(|facts| facts.name == class) {
                facts.default_props = Some(spec);
            }
        }
        "components" => {
            if file.imports.contains_key(&class) {
                modify(file, &class, ModKind::Components(spec), |_| {});
            } else if let Some(facts) = file.classes.iter_mut().find(|facts| facts.name == class) {
                if facts.components.is_some() {
                    // a second map: both count
                    facts.extra_components.extend(spec.entries.iter().cloned());
                    facts.constructor_components |= spec.unreadable;
                } else {
                    facts.components = Some(spec);
                }
            }
        }
        _ => {}
    }
}

fn read_call(file: &mut JsComponentFile, call: &oxc::ast::ast::CallExpression<'_>, source: &str, patch_names: &[&str]) {
    let arguments: Vec<&Expression<'_>> = call.arguments.iter().filter_map(|argument| argument.as_expression()).collect();
    if call.arguments.len() != arguments.len() {
        return;
    }
    if is_assign_call(call) {
        let Some(first) = arguments.first() else { return };
        // `Object.assign(X.components, {..})`, `Object.assign(X.props, {..})`
        if let Some((class, member)) = static_member(first) {
            let class = class.to_string();
            match member {
                "components" => {
                    let mut spec = Spec::default();
                    for argument in &arguments[1..] {
                        match argument.without_parentheses() {
                            Expression::ObjectExpression(object) => read_object(object, source, &mut spec),
                            _ => spec.unreadable = true,
                        }
                    }
                    let entries = spec.entries.clone();
                    let unreadable = spec.unreadable;
                    modify(file, &class, ModKind::Components(spec), |facts| {
                        facts.extra_components.extend(entries);
                        if unreadable {
                            facts.constructor_components = true;
                        }
                    });
                }
                "props" => modify(file, &class, ModKind::Mutates, |facts| facts.mutated = true),
                _ => {}
            }
            return;
        }
        // `Object.assign(X, {..})`
        if let Some(class) = identifier_of(first) {
            let class = class.to_string();
            modify(file, &class, ModKind::Mutates, |facts| facts.mutated = true);
        }
        return;
    }
    // `X.props.push(..)`, `X.props.splice(..)`
    if let Expression::StaticMemberExpression(callee) = call.callee.without_parentheses()
        && let Some((class, "props")) = static_member(&callee.object)
    {
        let class = class.to_string();
        modify(file, &class, ModKind::Mutates, |facts| facts.mutated = true);
        return;
    }
    // `patch(X, { props: {..}, components: {..} })`
    let Some(callee) = identifier_of(&call.callee) else { return };
    if !patch_names.contains(&callee) || arguments.len() != 2 {
        return;
    }
    let (Some(class), Expression::ObjectExpression(object)) = (identifier_of(arguments[0]), arguments[1].without_parentheses()) else { return };
    let class = class.to_string();
    for property in &object.properties {
        let ObjectPropertyKind::ObjectProperty(property) = property else { continue };
        match key_name(&property.key).as_deref() {
            Some("props") => {
                let spec = read_spec(&property.value, source);
                let target = target_of(file, &class);
                file.modifiers.push(Modifier { target, kind: ModKind::Props(spec) });
            }
            Some("components") => {
                let spec = read_spec(&property.value, source);
                let target = target_of(file, &class);
                file.modifiers.push(Modifier { target, kind: ModKind::Components(spec) });
            }
            _ => {}
        }
    }
}

fn facts_of(file: &JsComponentFile) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    file.broken.hash(&mut hasher);
    file.classes.hash(&mut hasher);
    let mut consts: Vec<_> = file.consts.iter().collect();
    consts.sort_by(|a, b| a.0.cmp(b.0));
    for (name, spec) in consts {
        (name, spec).hash(&mut hasher);
    }
    file.modifiers.hash(&mut hasher);
    let mut imports: Vec<_> = file.imports.iter().map(|(name, import)| (name.clone(), import.specifier.clone(), format!("{:?}", import.kind))).collect();
    imports.sort();
    imports.hash(&mut hasher);
    hasher.finish()
}

// ———————————————————————————————————————————————————— the manager ————————————————————————————————————————————————————

/// A class of a file
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClassRef {
    pub path: String,
    pub name: String,
}

/// What a read of the facts looked at, so that a change of it is a reason to check again
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Dep {
    /// The facts of a file (its words, with `true`)
    File(String, bool),
    /// The patches and the assignments that name a class
    Modifiers(ClassRef),
    /// The patch files of the members ([`crate::core::js_patches`])
    Patches,
    /// The classes that extend a class and render its template: a new one or a changed one
    Subclasses,
    /// The classes that name a template as their own
    Template(String),
}

/// The stamps of the modifiers of every class, and the generation they were made at
type ModifierStamps = (u64, Arc<HashMap<ClassRef, u64>>);

#[derive(Debug, Default)]
pub struct JsComponentMgr {
    files: HashMap<String, JsComponentFile>,
    /// The files that have a modifier
    modifier_files: HashSet<String>,
    generation: u64,
    /// Bumped when the facts of a file change, not only its text
    facts_generation: u64,
    words: Arc<Mutex<HashMap<String, Arc<String>>>>,
    touched: Arc<Mutex<Vec<Dep>>>,
    /// The stamps of the modifiers by class, for the generation they were made at
    modifier_cache: Arc<Mutex<Option<ModifierStamps>>>,
    /// What `components_of` and `props_of` found for a class, with what they read, for one state of the facts
    info_cache: Arc<Mutex<InfoCache>>,
}

/// The caches behind a lock are not shared with the copy: it starts with empty ones. Every field is named, so that a new
/// one does not compile until it is decided.
impl Clone for JsComponentMgr {
    fn clone(&self) -> Self {
        let Self { files, modifier_files, generation, facts_generation, words: _, touched: _, modifier_cache: _, info_cache: _ } = self;
        Self {
            files: files.clone(),
            modifier_files: modifier_files.clone(),
            generation: *generation,
            facts_generation: *facts_generation,
            words: Default::default(),
            touched: Default::default(),
            modifier_cache: Default::default(),
            info_cache: Default::default(),
        }
    }
}

#[derive(Debug, Default)]
struct InfoCache {
    stamp: (u64, u64, u64),
    components: HashMap<ClassRef, (ComponentsInfo, Vec<Dep>)>,
    props: HashMap<ClassRef, (PropsInfo, Vec<Dep>)>,
}

/// What the props of a class are
#[derive(Debug, Clone, Default)]
pub struct PropsInfo {
    /// The names, and whether each is required in Owl 2 and in Owl 3
    pub names: HashMap<String, (bool, bool)>,
    pub complete: bool,
    pub declared: bool,
    pub star: bool,
    pub defaults: HashSet<String>,
    pub defaults_unreadable: bool,
    /// Names that a patch adds
    pub patch_added: HashSet<String>,
    pub mutated: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ComponentsInfo {
    /// The tags, and the class of each when it is found
    pub entries: HashMap<String, Option<ClassRef>>,
    pub complete: bool,
}

impl JsComponentMgr {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn index_file(&mut self, path: &str, mut file: JsComponentFile, broken: bool) {
        file.broken = broken;
        if broken {
            // the text does not give a program: what the last one had is kept, as broken
            if let Some(old) = self.files.get_mut(path) {
                if !old.broken {
                    old.broken = true;
                    old.facts_hash = facts_of(old);
                    self.generation += 1;
                    self.facts_generation += 1;
                }
                old.text_hash = file.text_hash;
                self.forget_words(path);
                return;
            }
        }
        file.facts_hash = facts_of(&file);
        let changed = self.files.get(path).is_none_or(|old| old.facts_hash != file.facts_hash || old.text_hash != file.text_hash);
        if file.modifiers.is_empty() {
            self.modifier_files.remove(path);
        } else {
            self.modifier_files.insert(path.to_string());
        }
        if file.is_empty() && !self.files.contains_key(path) {
            // nothing to say, nothing to keep: but a later change may need the stamp
            self.files.insert(path.to_string(), file);
            return;
        }
        if self.files.get(path).is_none_or(|old| old.facts_hash != file.facts_hash) && !file.is_empty() {
            self.facts_generation += 1;
        }
        if changed {
            self.generation += 1;
            self.forget_words(path);
        }
        self.files.insert(path.to_string(), file);
    }

    pub fn forget_file(&mut self, path: &str) {
        if self.files.remove(path).is_some() {
            self.generation += 1;
            self.facts_generation += 1;
        }
        self.modifier_files.remove(path);
        self.forget_words(path);
    }

    fn forget_words(&self, path: &str) {
        if let Ok(mut words) = self.words.lock() {
            words.remove(path);
        }
    }

    fn touch(&self, dep: Dep) {
        if let Ok(mut touched) = self.touched.lock() {
            touched.push(dep);
        }
    }

    /// Start to note what is read
    pub fn start_noting(&self) {
        if let Ok(mut touched) = self.touched.lock() {
            touched.clear();
        }
    }

    /// What was read since [`Self::start_noting`]
    pub fn take_noted(&self) -> Vec<Dep> {
        self.touched.lock().map(|mut touched| std::mem::take(&mut *touched)).unwrap_or_default()
    }

    fn file(&self, path: &str) -> Option<&JsComponentFile> {
        self.touch(Dep::File(path.to_string(), false));
        self.files.get(path)
    }

    /// The stamp of a dependency now
    pub fn stamp(&self, session: &SessionInfo, dep: &Dep) -> u64 {
        match dep {
            Dep::File(path, false) => self.files.get(path).map_or(0, |file| file.facts_hash ^ u64::from(file.broken)),
            Dep::File(path, true) => self.files.get(path).map_or(0, |file| file.text_hash),
            Dep::Modifiers(class) => self.modifier_stamps(session).get(class).copied().unwrap_or_else(|| std::collections::hash_map::DefaultHasher::new().finish()),
            Dep::Patches => session.sync_odoo.js_patches.generation(),
            Dep::Subclasses => self.facts_generation,
            Dep::Template(name) => {
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                let mut owners: Vec<(&str, &str)> = session.sync_odoo.component_mgr.components_by_template(name).map(|d| (d.file_path.as_str(), d.class_name.as_str())).collect();
                owners.sort();
                owners.hash(&mut hasher);
                hasher.finish()
            }
        }
    }

    pub fn file_of(&self, path: &str) -> Option<&JsComponentFile> {
        self.file(path)
    }

    /// The text of the file `path`, read when it is not known yet; dropped when the file changes
    pub fn text(&self, path: &str, text: impl FnOnce() -> Option<String>) -> Option<Arc<String>> {
        self.touch(Dep::File(path.to_string(), true));
        if let Some(found) = self.words.lock().ok()?.get(path) {
            return Some(found.clone());
        }
        let found = Arc::new(text()?);
        self.words.lock().ok()?.insert(path.to_string(), found.clone());
        Some(found)
    }

    /// Whether `word` is a word of the file; a file that cannot be read has every word
    pub fn has_word(&self, path: &str, word: &str, text: impl FnOnce() -> Option<String>) -> bool {
        self.text(path, text).is_none_or(|text| contains_word(&text, word))
    }

    /// Whether the file may define the member `word` ([`contains_member_def`]); a file that cannot be read
    /// defines every member
    pub fn has_member_def(&self, path: &str, word: &str, text: impl FnOnce() -> Option<String>) -> bool {
        self.text(path, text).is_none_or(|text| contains_member_def(&text, word))
    }

    /// Note that something that [`Self::stamp`] answers for was read
    pub fn note_read(&self, dep: Dep) {
        self.touch(dep);
    }

    fn class<'s>(&'s self, class: &ClassRef) -> Option<&'s ClassFacts> {
        self.file(&class.path)?.classes.iter().find(|facts| facts.name == class.name)
    }

    /// Whether the class names a template of its own
    pub fn has_own_template(&self, class: &ClassRef) -> bool {
        self.class(class).is_none_or(|facts| facts.template.is_some())
    }

    /// The classes of the file
    pub fn classes_in(&self, path: &str) -> Vec<ClassRef> {
        self.file(path).map(|file| file.classes.iter().map(|facts| ClassRef { path: path.to_string(), name: facts.name.clone() }).collect()).unwrap_or_default()
    }

    /// Whether the class gives `this` any name
    pub fn assigns_this(&self, class: &ClassRef) -> bool {
        self.class(class).is_none_or(|facts| facts.assigns_this)
    }

    /// The class that `import` names, imported by the file `importer`
    pub fn class_imported(&self, session: &SessionInfo, importer: &str, import: &ImportSource) -> Option<ClassRef> {
        if import.specifier == "@odoo/owl" {
            return None;
        }
        let path = resolve_import_specifier(session, &import.specifier, importer)?;
        let file = self.file(&path)?;
        let facts = file.classes.iter().find(|facts| match &import.kind {
            JsImportKind::Named(name) => facts.name == *name && facts.export == JsExportKind::Named,
            JsImportKind::Default => facts.export == JsExportKind::Default,
        })?;
        Some(ClassRef { path, name: facts.name.clone() })
    }

    /// The class that the name `name` stands for in the file `path`
    pub fn class_named(&self, session: &SessionInfo, path: &str, name: &str) -> Option<ClassRef> {
        let file = self.file(path)?;
        match file.imports.get(name) {
            Some(import) => self.class_imported(session, path, import),
            None => file.classes.iter().find(|facts| facts.name == name).map(|facts| ClassRef { path: path.to_string(), name: facts.name.clone() }),
        }
    }

    /// The class and the classes it extends, and whether the chain ends at Owl's `Component`
    pub fn chain(&self, session: &SessionInfo, start: &ClassRef) -> (Vec<ClassRef>, bool) {
        let mut out = vec![start.clone()];
        let mut current = start.clone();
        for _ in 0..MAX_DEPTH {
            let Some(facts) = self.class(&current) else { return (out, false) };
            if facts.opaque_super {
                return (out, false);
            }
            let next = match (&facts.super_local, &facts.super_import) {
                (Some(local), _) => self.class_named(session, &current.path, local),
                (None, Some(import)) if import.specifier == "@odoo/owl" => return (out, true),
                (None, Some(import)) => self.class_imported(session, &current.path, import),
                (None, None) => return (out, false),
            };
            let Some(next) = next else { return (out, false) };
            if out.contains(&next) {
                return (out, false);
            }
            out.push(next.clone());
            current = next;
        }
        (out, false)
    }

    /// The modifiers that name `class`
    fn modifiers_of(&self, session: &SessionInfo, class: &ClassRef) -> Vec<(&String, &Modifier)> {
        self.touch(Dep::Modifiers(class.clone()));
        self.modifiers_named(session, class)
    }

    /// The stamp of every class that a modifier names, read from the modifiers once for each generation of the facts: a stamp is asked
    /// for by every check of a template (`note`) and by every change (`changed`), and a pass over the modifiers is long
    fn modifier_stamps(&self, session: &SessionInfo) -> Arc<HashMap<ClassRef, u64>> {
        if let Ok(cache) = self.modifier_cache.lock() && let Some((generation, stamps)) = cache.as_ref() && *generation == self.generation {
            return stamps.clone();
        }
        let mut hashers: HashMap<ClassRef, std::collections::hash_map::DefaultHasher> = HashMap::default();
        let mut paths: Vec<&String> = self.modifier_files.iter().collect();
        paths.sort();
        for path in paths {
            let Some(file) = self.files.get(path) else { continue };
            for modifier in &file.modifiers {
                let class = match &modifier.target.import {
                    Some(import) => self.class_imported(session, path, import),
                    None => Some(ClassRef { path: path.clone(), name: modifier.target.name.clone() }),
                };
                if let Some(class) = class {
                    (path, modifier).hash(hashers.entry(class).or_default());
                }
            }
        }
        let stamps: Arc<HashMap<ClassRef, u64>> = Arc::new(hashers.into_iter().map(|(class, hasher)| (class, hasher.finish())).collect());
        if let Ok(mut cache) = self.modifier_cache.lock() {
            *cache = Some((self.generation, stamps.clone()));
        }
        stamps
    }

    /// The modifiers that name `class`, in the order of their files; a read of them is no dependency
    fn modifiers_named(&self, session: &SessionInfo, class: &ClassRef) -> Vec<(&String, &Modifier)> {
        let mut found = vec![];
        let mut paths: Vec<&String> = self.modifier_files.iter().collect();
        paths.sort();
        for path in paths {
            let Some(file) = self.files.get(path) else { continue };
            for modifier in &file.modifiers {
                let same = match &modifier.target.import {
                    Some(import) => self.class_imported(session, path, import).as_ref() == Some(class),
                    None => path == &class.path && modifier.target.name == class.name,
                };
                if same {
                    found.push((path, modifier));
                }
            }
        }
        found
    }

    fn const_spec<'s>(&'s self, session: &SessionInfo, path: &str, name: &str) -> Option<(String, &'s Spec)> {
        let file = self.file(path)?;
        if let Some(spec) = file.consts.get(name) {
            return Some((path.to_string(), spec));
        }
        let import = file.imports.get(name)?;
        let JsImportKind::Named(imported) = &import.kind else { return None };
        let target = resolve_import_specifier(session, &import.specifier, path)?;
        let spec = self.file(&target)?.consts.get(imported)?;
        Some((target, spec))
    }

    pub fn props_of(&self, session: &SessionInfo, class: &ClassRef) -> PropsInfo {
        let stamp = self.info_stamp(session);
        if let Ok(mut cache) = self.info_cache.lock() {
            if cache.stamp != stamp {
                *cache = InfoCache { stamp, ..InfoCache::default() };
            } else if let Some((info, deps)) = cache.props.get(class) {
                let (info, deps) = (info.clone(), deps.clone());
                drop(cache);
                self.retouch(deps);
                return info;
            }
        }
        let before = self.touched.lock().map_or(0, |touched| touched.len());
        let info = self.props_in(session, class, 0);
        let deps = self.touched.lock().map(|touched| touched.get(before..).unwrap_or_default().to_vec()).unwrap_or_default();
        if let Ok(mut cache) = self.info_cache.lock() && cache.stamp == stamp {
            cache.props.insert(class.clone(), (info.clone(), deps));
        }
        info
    }

    fn props_in(&self, session: &SessionInfo, class: &ClassRef, depth: usize) -> PropsInfo {
        let mut info = PropsInfo { complete: true, ..PropsInfo::default() };
        if depth > MAX_DEPTH {
            info.complete = false;
            return info;
        }
        let (chain, whole) = self.chain(session, class);
        info.complete = whole;
        if self.file(&class.path).is_none_or(|file| file.broken) {
            info.complete = false;
        }
        for member in &chain {
            let Some(facts) = self.class(member) else {
                info.complete = false;
                continue;
            };
            if self.file(&member.path).is_none_or(|file| file.broken) {
                info.complete = false;
            }
            info.mutated |= facts.mutated;
            for (modifier_path, modifier) in self.modifiers_of(session, member) {
                match &modifier.kind {
                    ModKind::Props(spec) => {
                        info.patch_added.extend(spec.entries.iter().filter_map(|entry| match entry {
                            Entry::Key { name, .. } => Some(name.clone()),
                            _ => None,
                        }));
                        // `...X.props` of the class itself keeps what it has
                        let itself = |entry: &Entry| matches!(entry, Entry::SpreadMember(class, what) if what == "props" && self.class_named(session, modifier_path, class).as_ref() == Some(member));
                        if spec.unreadable || spec.star || spec.entries.iter().any(|entry| !matches!(entry, Entry::Key { .. }) && !itself(entry)) {
                            info.mutated = true;
                        }
                    }
                    ModKind::Mutates => info.mutated = true,
                    ModKind::Components(_) => {}
                }
            }
        }
        // the nearest declaration
        if let Some((owner, spec)) = chain.iter().find_map(|member| Some((member, self.class(member)?.props.as_ref()?))) {
            info.declared = true;
            self.eval_props(session, &owner.path, spec, depth, &mut info);
        }
        // the nearest `defaultProps`
        if let Some(spec) = chain.iter().find_map(|member| self.class(member)?.default_props.as_ref()) {
            for entry in &spec.entries {
                match entry {
                    Entry::Key { name, .. } => {
                        info.defaults.insert(name.clone());
                    }
                    _ => info.defaults_unreadable = true,
                }
            }
            info.defaults_unreadable |= spec.unreadable;
        }
        info
    }

    fn eval_props(&self, session: &SessionInfo, path: &str, spec: &Spec, depth: usize, info: &mut PropsInfo) {
        info.star |= spec.star;
        if spec.unreadable {
            info.complete = false;
        }
        for entry in &spec.entries {
            match entry {
                Entry::Key { name, required2, required3, .. } => {
                    info.names.insert(name.clone(), (*required2, *required3));
                }
                Entry::SpreadConst(name) => match self.const_spec(session, path, name) {
                    Some((target, inner)) if depth < MAX_DEPTH => self.eval_props(session, &target, inner, depth + 1, info),
                    _ => info.complete = false,
                },
                Entry::SpreadMember(class, member) if member == "props" => match self.class_named(session, path, class) {
                    Some(inner) => {
                        let found = self.props_in(session, &inner, depth + 1);
                        info.complete &= found.complete;
                        info.star |= found.star;
                        info.mutated |= found.mutated;
                        info.patch_added.extend(found.patch_added);
                        for (name, required) in found.names {
                            info.names.insert(name, required);
                        }
                    }
                    None => info.complete = false,
                },
                Entry::SpreadMember(..) => info.complete = false,
            }
        }
    }

    pub fn components_of(&self, session: &SessionInfo, class: &ClassRef) -> ComponentsInfo {
        let stamp = self.info_stamp(session);
        if let Ok(mut cache) = self.info_cache.lock() {
            if cache.stamp != stamp {
                *cache = InfoCache { stamp, ..InfoCache::default() };
            } else if let Some((info, deps)) = cache.components.get(class) {
                let (info, deps) = (info.clone(), deps.clone());
                drop(cache);
                self.retouch(deps);
                return info;
            }
        }
        let before = self.touched.lock().map_or(0, |touched| touched.len());
        let info = self.components_in(session, class, 0);
        let deps = self.touched.lock().map(|touched| touched.get(before..).unwrap_or_default().to_vec()).unwrap_or_default();
        if let Ok(mut cache) = self.info_cache.lock() && cache.stamp == stamp {
            cache.components.insert(class.clone(), (info.clone(), deps));
        }
        info
    }

    /// What decides whether what was found for a class is still true
    fn info_stamp(&self, session: &SessionInfo) -> (u64, u64, u64) {
        (self.generation, self.facts_generation, session.sync_odoo.js_patches.generation())
    }

    /// Note again what a cached answer read
    fn retouch(&self, deps: Vec<Dep>) {
        if let Ok(mut touched) = self.touched.lock() {
            touched.extend(deps);
        }
    }

    fn components_in(&self, session: &SessionInfo, class: &ClassRef, depth: usize) -> ComponentsInfo {
        let mut info = ComponentsInfo { complete: true, ..ComponentsInfo::default() };
        if depth > MAX_DEPTH {
            info.complete = false;
            return info;
        }
        let (chain, whole) = self.chain(session, class);
        info.complete = whole;
        // a class of the chain that writes into its constructor's map: the map is not the one it declares
        if chain.iter().any(|member| self.class(member).is_none_or(|facts| facts.constructor_components)) {
            info.complete = false;
        }
        for member in &chain {
            let Some(facts) = self.class(member) else {
                info.complete = false;
                break;
            };
            if self.file(&member.path).is_none_or(|file| file.broken) {
                info.complete = false;
            }
            for (modifier_path, modifier) in self.modifiers_of(session, member) {
                if let ModKind::Components(spec) = &modifier.kind {
                    info.complete &= !spec.unreadable;
                    for entry in &spec.entries {
                        match entry {
                            Entry::Key { name, value, .. } => {
                                let child = value.as_ref().and_then(|value| self.class_named(session, modifier_path, value));
                                info.entries.entry(name.clone()).or_insert(child);
                            }
                            // `...X.components` of the class itself keeps what it has
                            Entry::SpreadMember(class, what) if what == "components" && self.class_named(session, modifier_path, class).as_ref() == Some(member) => {}
                            _ => info.complete = false,
                        }
                    }
                }
            }
            for entry in &facts.extra_components {
                if let Entry::Key { name, value, .. } = entry {
                    let child = value.as_ref().and_then(|value| self.class_named(session, &member.path, value));
                    info.entries.entry(name.clone()).or_insert(child);
                }
            }
            if let Some(spec) = &facts.components {
                self.eval_components(session, &member.path, spec, depth, &mut info);
                break;
            }
        }
        info
    }

    fn eval_components(&self, session: &SessionInfo, path: &str, spec: &Spec, depth: usize, info: &mut ComponentsInfo) {
        if spec.unreadable || spec.star {
            info.complete = false;
        }
        for entry in &spec.entries {
            match entry {
                Entry::Key { name, value, .. } => {
                    let child = value.as_ref().and_then(|value| self.class_named(session, path, value));
                    info.entries.insert(name.clone(), child);
                }
                Entry::SpreadConst(name) => match self.const_spec(session, path, name) {
                    Some((target, inner)) if depth < MAX_DEPTH => self.eval_components(session, &target, inner, depth + 1, info),
                    _ => info.complete = false,
                },
                Entry::SpreadMember(class, member) if member == "components" => match self.class_named(session, path, class) {
                    Some(inner) => {
                        let found = self.components_in(session, &inner, depth + 1);
                        info.complete &= found.complete;
                        for (name, child) in found.entries {
                            info.entries.insert(name, child);
                        }
                    }
                    None => info.complete = false,
                },
                Entry::SpreadMember(..) => info.complete = false,
            }
        }
    }
}

/// Whether `word` is a word of `text`: not a part of a longer name
pub fn contains_word(text: &str, word: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    text.match_indices(word).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(is_word) && !text[at + word.len()..].chars().next().is_some_and(is_word)
    })
}

/// Whether `word` is a word of `text` in a place that may define it: any occurrence counts
/// (`m() {`, `get m`, `m:`, `{ m } = this`, `"m"`) except a read after a dot (`this.m`, `x?.m`),
/// which counts only when it is assigned: `this.m = ..`, `X.prototype.m = ..`, or as a target of a
/// destructuring assignment (`[this.m] = ..`, `({ k: this.m } = ..)`)
pub fn contains_member_def(text: &str, word: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    text.match_indices(word).any(|(at, _)| {
        let before = &text[..at];
        let after = &text[at + word.len()..];
        if before.chars().next_back().is_some_and(is_word) || after.chars().next().is_some_and(is_word) {
            return false;
        }
        // a dot on the same line (`this.m`, `this\n    .m`); a dot that ends a line ends a sentence of a comment
        !before.trim_end_matches([' ', '\t']).ends_with('.') || is_assigned_target(after)
    })
}

/// Whether the text after a member (`this.m|...`) assigns it: `= ..`, or the end of a destructuring
/// pattern followed by `= ..` (`[this.m, x] = ..`, `({ k: this.m } = ..)`)
fn is_assigned_target(after: &str) -> bool {
    let is_assign = |rest: &str| rest.starts_with('=') && !rest.starts_with("==") && !rest.starts_with("=>");
    let mut rest = after.trim_start();
    loop {
        if is_assign(rest) {
            return true;
        }
        if !rest.starts_with([',', ']', '}']) {
            return false;
        }
        // to the bracket that closes the pattern the member is in
        let mut depth = 0usize;
        let mut end = None;
        for (i, c) in rest.char_indices() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' if depth == 0 => return false,
                ']' | '}' if depth == 0 => {
                    end = Some(i + 1);
                    break;
                }
                ')' | ']' | '}' => depth -= 1,
                ';' if depth == 0 => return false,
                _ => {}
            }
        }
        let Some(end) = end else { return false };
        rest = rest[end..].trim_start();
    }
}

/// The identifier-like words of a text
pub fn words_of(text: &str) -> HashSet<String> {
    let mut words = HashSet::default();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_alphabetic() || c == b'_' || c == b'$' || c >= 0x80 {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$' || bytes[i] >= 0x80) {
                i += 1;
            }
            if let Some(word) = text.get(start..i) {
                words.insert(word.to_string());
            }
        } else {
            i += 1;
        }
    }
    words
}

/// The text of a JS file: of its document, or of the disk
pub fn text_of(session: &SessionInfo, path: &str) -> Option<String> {
    crate::features::hierarchy::HierarchyFeature::text_of(session, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc::allocator::Allocator;
    use oxc::parser::Parser;
    use oxc::span::SourceType;

    #[test]
    fn a_copy_shares_no_cache() {
        let one = JsComponentMgr::default();
        let two = one.clone();
        assert!(!Arc::ptr_eq(&one.words, &two.words));
        assert!(!Arc::ptr_eq(&one.touched, &two.touched));
        assert!(!Arc::ptr_eq(&one.modifier_cache, &two.modifier_cache));
        assert!(!Arc::ptr_eq(&one.info_cache, &two.info_cache));
    }

    fn file_of(source: &str) -> JsComponentFile {
        let allocator = Allocator::default();
        let ret = Parser::new(&allocator, source, SourceType::mjs()).parse();
        let program = allocator.alloc(ret.program);
        let parsed = crate::core::file_mgr::FileInfo::collect_js_imports(&ret.module_record);
        extract(program, source, &parsed.exports, &parsed.import_bindings)
    }

    fn keys(spec: &Spec) -> Vec<(String, bool, bool)> {
        spec.entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Key { name, required2, required3, .. } => Some((name.clone(), *required2, *required3)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn owl2_object_and_list_forms_tell_required_from_optional() {
        let file = file_of(
            "import { Component } from '@odoo/owl';
export class A extends Component {
    static props = { a: String, b: { type: Number, optional: true }, 'c?': Boolean, d: { type: Object, optional: false }, '*': true };
}
export class B extends Component {
    static props = ['x', 'y?'];
}",
        );
        let a = file.classes[0].props.as_ref().unwrap();
        assert!(a.star);
        assert_eq!(keys(a), vec![("a".into(), true, false), ("b".into(), false, false), ("c".into(), false, false), ("d".into(), true, false)]);
        let b = file.classes[1].props.as_ref().unwrap();
        assert!(b.list);
        assert_eq!(keys(b), vec![("x".into(), true, true), ("y".into(), false, false)]);
    }

    #[test]
    fn owl3_required_only_when_literally_a_type_without_optional() {
        let file = file_of(
            "import { Component, t, useProps } from '@odoo/owl';
export class A extends Component {
    props = useProps({ a: t.string(), b: t.number().optional(), c: someType });
}
export class B extends Component {
    props = useProps();
}
export class C extends Component {
    props = useProps.static({ a: 1 });
}",
        );
        assert_eq!(keys(file.classes[0].props.as_ref().unwrap()), vec![("a".into(), true, true), ("b".into(), true, false), ("c".into(), true, false)]);
        assert!(file.classes[1].props.as_ref().unwrap().star);
        assert!(file.classes[2].props.as_ref().unwrap().unreadable);
    }

    #[test]
    fn what_is_not_read_is_marked() {
        let file = file_of(
            "import { Component } from '@odoo/owl';
export class A extends Component {
    static props = { ...makeProps(), a: String };
    static components = { ...Other.components, B, C: D };
}
A.components.E = F;
A.props.push('z');",
        );
        let class = &file.classes[0];
        assert!(class.props.as_ref().unwrap().unreadable);
        assert!(class.mutated);
        let components = class.components.as_ref().unwrap();
        assert!(!components.unreadable);
        assert!(components.entries.contains(&Entry::SpreadMember("Other".into(), "components".into())));
        assert_eq!(class.extra_components.len(), 1);
    }

    #[test]
    fn assigned_props_of_a_class_without_a_declaration_are_its_declaration() {
        let file = file_of(
            "import { Component } from '@odoo/owl';
export class A extends Component {}
A.props = { a: String };
A.defaultProps = { a: 'x' };
export class B extends Component {
    static props = { a: String };
}
B.props = { b: String };",
        );
        assert_eq!(keys(file.classes[0].props.as_ref().unwrap()), vec![("a".into(), true, false)]);
        assert!(file.classes[0].default_props.is_some());
        // a second declaration is a change that is not read
        assert!(file.classes[1].mutated);
    }

    #[test]
    fn words_are_identifier_like_names() {
        let words = words_of("this.fooBar = $x + _y1; // note\n'text word'");
        for word in ["this", "fooBar", "$x", "_y1", "note", "text", "word"] {
            assert!(words.contains(word), "{word}");
        }
        assert!(!words.contains("1"));
    }
}
