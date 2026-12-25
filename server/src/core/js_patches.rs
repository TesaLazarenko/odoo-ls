//! The members that `patch(X.prototype, {...})` adds to a class (docs/work/js-impl/DESIGN-E.md, sections 1 to 4).
//!
//! The file the user edits is never rewritten. [`extract`] finds the patches of a file and the edits that turn it into its
//! class copy: the text with every `patch(X.prototype, {...})` written as `class $z extends X {...}`, at the same length
//! (in UTF-16 units) and with the same line breaks, so a position of the copy is the same position of the real file. The
//! copy ends with an `export` the file does not have. [`JsPatchMgr`] keeps the records per file (filled by
//! `FileInfo::apply_parsed_js`, emptied by `FileMgr::delete_entry`) and builds the members document: for each class that a
//! patch adds a name to, an `interface` that is merged into the class and takes the type of the member from the copy.

use std::hash::{Hash, Hasher};

use oxc::ast::ast::{
    AssignmentExpression, AssignmentOperator, AssignmentTarget, Class, ClassElement, Expression, Function, ObjectExpression,
    ObjectPropertyKind, Program, PropertyKey, PropertyKind, Statement,
};
use oxc::ast_visit::{Visit, walk};
use oxc::span::GetSpan;
use ruff_text_size::{TextRange, TextSize};

use crate::{
    core::{
        js_arch_builder::{ImportSource, JsExportKind, JsImportKind},
        js_import_graph::resolve_import_specifier,
        js_last_good::{moved, relocate},
    },
    threads::SessionInfo,
    utils::{HashMap, HashSet},
};

/// The end of the name of the class copy of `<stem>.js`: `<stem>.__ols_class__.js`
pub const COPY_SUFFIX: &str = ".__ols_class__.js";
/// The name of the members document
pub const MEMBERS_DOC: &str = "odoo-ls.members.d.ts";

/// Names that every Owl component has: a patch that assigns one adds nothing
pub const OWL_NAMES: &[&str] = &[
    "props", "env", "setup", "render", "willStart", "mounted", "willPatch", "patched", "willUnmount", "willDestroy", "components", "__owl__", "constructor",
];

/// A file of the JS suites of a module: no copy, and no member of it is declared
fn is_test_file(path: &str) -> bool {
    path.contains("/static/tests/")
}

/// Whether `path` is a class copy
pub fn is_copy_path(path: &str) -> bool {
    path.ends_with(COPY_SUFFIX)
}

/// The path of the class copy of the real file `path`
pub fn copy_path(path: &str) -> String {
    format!("{}{COPY_SUFFIX}", path.strip_suffix(".js").unwrap_or(path))
}

/// The real file of the class copy `path`
pub fn real_path_of_copy(path: &str) -> Option<String> {
    path.strip_suffix(COPY_SUFFIX).map(|stem| format!("{stem}.js"))
}

/// Whether `path` is the members document
pub fn is_members_doc_path(path: &str) -> bool {
    path.rsplit(['/', '\\']).next().is_some_and(|name| name == MEMBERS_DOC)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemberKind {
    Method,
    Getter,
    Setter,
    Value,
    /// `this.name = ...` in a method of the patch
    Assigned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchMember {
    pub name: String,
    pub kind: MemberKind,
    /// The name where the member is defined: the key, or the first `this.name =`
    pub range: TextRange,
    /// The places of `this.name =`, the first included for an assigned member
    pub assigned: Vec<TextRange>,
    /// The member's text mentions `super.<name>`: it overrides something
    pub uses_super: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    /// The text from `patch(` to the end of the literal
    pub span: TextRange,
    /// The name of the patched class in the file
    pub target: String,
    pub import: Option<ImportSource>,
    /// The name of the class in the copy; empty when the patch has no copy
    pub class_name: String,
    pub members: Vec<PatchMember>,
}

/// A class of the file, for the chain of a patched class
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassInfo {
    pub name: String,
    pub exported: bool,
    pub super_local: Option<String>,
    pub super_import: Option<ImportSource>,
    /// The class extends something that is no plain name (a call, a member): its members are not known
    pub opaque_super: bool,
    /// Methods, accessors, fields and `this.x =` of the class
    pub members: HashSet<String>,
}

/// A change of the real text that makes the copy
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: TextRange,
    /// What the real text has at `range` (to find the place again after an edit)
    pub original: String,
    pub text: String,
}

/// The class of a patch that is a variable or the result of a function (`patch(X.prototype, patchVar)`): its body is written again
/// at the end of the copy, as lines that follow the real lines by a fixed shift (the object stays where it is in the real part)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tail {
    /// The first and last line of the body in the real file
    pub real_first: u32,
    pub real_last: u32,
    /// The line of `class $z extends X {` in the copy: the body follows it
    pub header: u32,
    /// The text, from the line break before the header to the closing brace
    pub text: String,
    /// The literal in the real file, and the edits that turn its properties into the members of the class
    pub object: TextRange,
    pub edits: Vec<Edit>,
    pub class_name: String,
    pub target: String,
}

/// The text of a tail for the literal at `object` of `source`: the lines after the brace, edited, under the header
fn render_tail(source: &str, object: TextRange, edits: &[Edit], class_name: &str, target: &str) -> Option<String> {
    let (start, end) = (object.start().to_usize(), object.end().to_usize());
    let line_end = start + source.get(start..)?.find('\n')?;
    // the brace ends its line, or only a line comment follows it
    let rest = source[start + 1..line_end].trim();
    if line_end >= end || !(rest.is_empty() || rest.starts_with("//")) {
        return None;
    }
    let body_start = line_end + 1;
    let shifted: Vec<Edit> = edits.iter()
        .filter(|edit| edit.range.start().to_usize() >= body_start && edit.range.end().to_usize() <= end)
        .map(|edit| Edit { range: range_of(u32::from(edit.range.start()) - body_start as u32, u32::from(edit.range.end()) - body_start as u32), ..edit.clone() })
        .collect();
    let body = apply_edits(source.get(body_start..end)?, &shifted, &[], &[]);
    Some(format!("\nclass {class_name} extends {target} {{\n{body}"))
}

/// The lines of the body of the literal at `object`: the first after the brace, and the last
fn body_lines(source: &str, object: TextRange) -> (u32, u32) {
    let (start, end) = (object.start().to_usize(), object.end().to_usize());
    (source[..start].matches('\n').count() as u32 + 1, source[..end].matches('\n').count() as u32)
}

impl Tail {
    /// The line of the copy that stands for the line `line` of the real file
    pub fn to_copy(&self, line: u32) -> Option<u32> {
        (self.real_first <= line && line <= self.real_last).then(|| self.header + 1 + (line - self.real_first))
    }

    /// The line of the real file that the line `line` of the copy stands for
    pub fn to_real(&self, line: u32) -> Option<u32> {
        let last = self.header + 1 + (self.real_last - self.real_first);
        (self.header < line && line <= last).then(|| self.real_first + (line - self.header - 1))
    }
}

#[derive(Debug, Clone, Default)]
pub struct JsPatchFile {
    pub tails: Vec<Tail>,
    pub patches: Vec<Patch>,
    pub classes: Vec<ClassInfo>,
    /// `(specifier, [(exported name, name there)])`; no names is `export * from`
    pub reexports: Vec<(String, Vec<(String, String)>)>,
    pub imports: HashMap<String, ImportSource>,
    pub edits: Vec<Edit>,
    /// The names that the copy exports, in the order of the patches
    pub exported: Vec<String>,
    /// What the declarations see of the file: the names, never a position
    pub facts: u64,
}

impl JsPatchFile {
    pub fn is_empty(&self) -> bool {
        self.patches.is_empty() && self.classes.is_empty() && self.reexports.is_empty()
    }
}

// ———————————————————————————————————————————— the extraction ————————————————————————————————————————————

/// The class copy of `text` and the patches in it, without the session. For the tests and for [`extract`].
pub fn extract(program: &Program<'_>, source: &str, exports: &HashMap<String, JsExportKind>, imports: &HashMap<String, ImportSource>, reexports: &[String]) -> JsPatchFile {
    let mut file = JsPatchFile { imports: imports.clone(), ..JsPatchFile::default() };
    let mut finder = ClassFinder { exports, imports, out: &mut file.classes };
    finder.visit_program(program);
    // `export ... from`: any name of that module may come through
    file.reexports = reexports.iter().map(|specifier| (specifier.clone(), vec![])).collect();
    if source.contains("patch(") {
        let patch_names: Vec<&str> = imports.iter()
            .filter(|(_, import)| import.specifier.ends_with("utils/patch") && import.kind == JsImportKind::Named("patch".to_string()))
            .map(|(local, _)| local.as_str())
            .collect();
        let mut used: Vec<String> = vec![];
        let (objects, returned) = local_objects(program);
        let first_header = source.matches('\n').count() as u32 + 1;
        let mut next_header = first_header;
        for statement in &program.body {
            // `patch(..);`, or the call kept in a variable: `export const unpatch = patch(..);` (no copy of the class for it)
            let (call, stmt_end, declared) = match statement {
                Statement::ExpressionStatement(statement) => match statement.expression.without_parentheses() {
                    Expression::CallExpression(call) => (call, statement.span.end, false),
                    _ => continue,
                },
                other => {
                    let declaration = match other {
                        Statement::ExportDeclaration(export) => Some(&export.declaration),
                        other => other.as_declaration(),
                    };
                    let Some(oxc::ast::ast::Declaration::VariableDeclaration(variables)) = declaration else { continue };
                    let [variable] = variables.declarations.as_slice() else { continue };
                    let Some(Expression::CallExpression(call)) = variable.init.as_ref().map(|init| init.without_parentheses()) else { continue };
                    (call, variables.span.end, true)
                }
            };
            let Expression::Identifier(callee) = call.callee.without_parentheses() else { continue };
            if !patch_names.contains(&callee.name.as_str()) || call.arguments.len() != 2 {
                continue;
            }
            let (Some(first), Some(second)) = (call.arguments[0].as_expression(), call.arguments[1].as_expression()) else { continue };
            let Expression::StaticMemberExpression(target) = first.without_parentheses() else { continue };
            let (Expression::Identifier(target_name), "prototype") = (target.object.without_parentheses(), target.property.name.as_str()) else { continue };
            // a literal in the call, or a variable or the result of a function of the file (the body is written again at the end)
            let (object, in_place) = match second.without_parentheses() {
                Expression::ObjectExpression(object) => (&**object, true),
                Expression::Identifier(name) => match objects.get(name.name.as_str()) {
                    Some(object) => (*object, false),
                    None => continue,
                },
                Expression::CallExpression(inner) if inner.arguments.is_empty() => match inner.callee.without_parentheses() {
                    Expression::Identifier(name) => match returned.get(name.name.as_str()) {
                        Some(object) => (*object, false),
                        None => continue,
                    },
                    _ => continue,
                },
                _ => continue,
            };
            let span = if in_place { range_of(call.span.start, object.span.end) } else { range_of(object.span.start, object.span.end) };
            let mut patch = read_patch(source, span, object, target_name.name.as_str(), imports);
            if declared {
                file.patches.push(patch);
                continue;
            }
            let mut edits = vec![];
            let Some(class_name) = pick_class_name(source, &used) else {
                file.patches.push(patch);
                continue;
            };
            if !in_place {
                let header = next_header.max(first_header);
                if let Some(tail) = tail_for(source, object, target_name.name.as_str(), &class_name, &patch, header) {
                    next_header = tail.header + 1 + (tail.real_last - tail.real_first) + 1;
                    patch.class_name = class_name.clone();
                    used.push(class_name.clone());
                    file.exported.push(class_name);
                    file.tails.push(tail);
                }
            } else if copy_edits(source, call.span.start as usize, object, stmt_end as usize, call.span.end as usize, target_name.name.as_str(), &class_name, &patch, &mut edits) {
                patch.class_name = class_name.clone();
                used.push(class_name.clone());
                file.exported.push(class_name);
                file.edits.extend(edits);
            }
            file.patches.push(patch);
        }
    }
    file.edits.sort_by_key(|edit| edit.range.start());
    file.facts = facts_of(&file);
    file
}

/// The object literals of the file that a patch may name: `const name = {...}`, and what `function name() { return {...}; }` returns
fn local_objects<'p, 'a>(program: &'p Program<'a>) -> (HashMap<String, &'p ObjectExpression<'a>>, HashMap<String, &'p ObjectExpression<'a>>) {
    let mut objects = HashMap::default();
    let mut returned = HashMap::default();
    for statement in &program.body {
        let declaration = match statement {
            Statement::ExportDeclaration(export) => Some(&export.declaration),
            other => other.as_declaration(),
        };
        match declaration {
            Some(oxc::ast::ast::Declaration::VariableDeclaration(variables)) => {
                for variable in &variables.declarations {
                    if let oxc::ast::ast::BindingPattern::BindingIdentifier(id) = &variable.id
                        && let Some(init) = &variable.init
                        && let Expression::ObjectExpression(object) = init.without_parentheses()
                    {
                        objects.insert(id.name.to_string(), &**object);
                    }
                }
            }
            Some(oxc::ast::ast::Declaration::FunctionDeclaration(function)) => {
                let (Some(id), Some(body)) = (&function.id, &function.body) else { continue };
                let returns: Vec<&ObjectExpression<'a>> = body.statements.iter().filter_map(|statement| match statement {
                    Statement::ReturnStatement(ret) => match ret.argument.as_ref()?.without_parentheses() {
                        Expression::ObjectExpression(object) => Some(&**object),
                        _ => None,
                    },
                    _ => None,
                }).collect();
                if let [only] = returns.as_slice() {
                    returned.insert(id.name.to_string(), *only);
                }
            }
            _ => {}
        }
    }
    (objects, returned)
}

/// The class that stands for the body of `object` at the end of the copy, with its header on the line `header`. `None` when the
/// brace is not the last thing of its line (the columns of the first line would not stay) or when the body has what a class cannot hold.
fn tail_for(source: &str, object: &ObjectExpression<'_>, target: &str, class_name: &str, patch: &Patch, header: u32) -> Option<Tail> {
    let range = range_of(object.span.start, object.span.end);
    let edits = body_edits(source, object, patch)?;
    let text = render_tail(source, range, &edits, class_name, target)?;
    let (real_first, real_last) = body_lines(source, range);
    Some(Tail { real_first, real_last, header, text, object: range, edits, class_name: class_name.to_string(), target: target.to_string() })
}

fn facts_of(file: &JsPatchFile) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for patch in &file.patches {
        (&patch.target, &patch.class_name, &patch.import.as_ref().map(|i| (&i.specifier, format!("{:?}", i.kind)))).hash(&mut hasher);
        for member in &patch.members {
            (&member.name, member.kind).hash(&mut hasher);
        }
    }
    for class in &file.classes {
        (&class.name, class.exported, &class.super_local, class.super_import.as_ref().map(|i| (&i.specifier, format!("{:?}", i.kind)))).hash(&mut hasher);
        let mut names: Vec<&String> = class.members.iter().collect();
        names.sort();
        names.hash(&mut hasher);
    }
    for (spec, names) in &file.reexports {
        (spec, names).hash(&mut hasher);
    }
    hasher.finish()
}

fn key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(ident) => Some(ident.name.to_string()),
        PropertyKey::StringLiteral(lit) => lit.value.as_str().map(str::to_string),
        _ => None,
    }
}

fn range_of(start: u32, end: u32) -> TextRange {
    TextRange::new(TextSize::new(start), TextSize::new(end.max(start)))
}

/// `this.name = ...` in a function, not in the functions nested in it (an arrow function has the same `this`)
struct AssignFinder {
    found: Vec<(String, TextRange)>,
}

impl<'a> Visit<'a> for AssignFinder {
    fn visit_function(&mut self, _: &Function<'a>, _: oxc::syntax::scope::ScopeFlags) {}

    fn visit_class(&mut self, _: &Class<'a>) {}

    fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
        if it.operator == AssignmentOperator::Assign
            && let AssignmentTarget::StaticMemberExpression(member) = &it.left
            && matches!(member.object.without_parentheses(), Expression::ThisExpression(_))
        {
            self.found.push((member.property.name.to_string(), range_of(member.property.span.start, member.property.span.end)));
        }
        walk::walk_assignment_expression(self, it);
    }
}

fn assigned_in(function: &Function<'_>) -> Vec<(String, TextRange)> {
    let mut finder = AssignFinder { found: vec![] };
    if let Some(body) = &function.body {
        for statement in &body.statements {
            finder.visit_statement(statement);
        }
    }
    finder.found
}

struct ClassFinder<'s> {
    exports: &'s HashMap<String, JsExportKind>,
    imports: &'s HashMap<String, ImportSource>,
    out: &'s mut Vec<ClassInfo>,
}

impl<'a> Visit<'a> for ClassFinder<'_> {
    fn visit_class(&mut self, it: &Class<'a>) {
        if let Some(id) = it.id.as_ref() {
            let name = id.name.to_string();
            let mut info = ClassInfo { name: name.clone(), exported: self.exports.get(name.as_str()) == Some(&JsExportKind::Named), ..ClassInfo::default() };
            match it.heritage.as_ref().map(|heritage| heritage.expression.without_parentheses()) {
                Some(Expression::Identifier(parent)) => match self.imports.get(parent.name.as_str()) {
                    Some(import) => info.super_import = Some(import.clone()),
                    None => info.super_local = Some(parent.name.to_string()),
                },
                Some(_) => info.opaque_super = true,
                None => {}
            }
            for element in &it.body.body {
                match element {
                    ClassElement::MethodDefinition(method) if !method.r#static => {
                        if let Some(name) = key_name(&method.key) {
                            info.members.insert(name);
                        }
                        info.members.extend(assigned_in(&method.value).into_iter().map(|(name, _)| name));
                    }
                    ClassElement::PropertyDefinition(property) if !property.r#static => {
                        if let Some(name) = key_name(&property.key) {
                            info.members.insert(name);
                        }
                    }
                    _ => {}
                }
            }
            self.out.push(info);
        }
        walk::walk_class(self, it);
    }
}

/// The members of the literal of a patch
fn read_patch(source: &str, span: TextRange, object: &ObjectExpression<'_>, target: &str, imports: &HashMap<String, ImportSource>) -> Patch {
    let mut members: Vec<PatchMember> = vec![];
    let mut assigned: Vec<(String, TextRange)> = vec![];
    for property in &object.properties {
        let ObjectPropertyKind::ObjectProperty(property) = property else { continue };
        let Some(name) = key_name(&property.key) else { continue };
        let kind = match property.kind {
            PropertyKind::Get => MemberKind::Getter,
            PropertyKind::Set => MemberKind::Setter,
            PropertyKind::Init if property.method => MemberKind::Method,
            PropertyKind::Init => MemberKind::Value,
        };
        let span = property.key.span();
        if members.iter().any(|member| member.name == name && member.kind != MemberKind::Assigned) {
            // a getter and its setter: one member; what the setter assigns counts
            if let Expression::FunctionExpression(function) = property.value.without_parentheses() {
                assigned.extend(assigned_in(function));
            }
            continue;
        }
        let uses_super = source.get(property.span.start as usize..property.span.end as usize).is_some_and(|text| text.contains(&format!("super.{name}")) || text.contains(&format!("super[\"{name}\"]")));
        members.push(PatchMember { name, kind, range: range_of(span.start, span.end), assigned: vec![], uses_super });
        if let Expression::FunctionExpression(function) = property.value.without_parentheses() {
            assigned.extend(assigned_in(function));
        }
    }
    for (name, range) in assigned {
        match members.iter_mut().find(|member| member.name == name) {
            Some(member) if member.kind == MemberKind::Assigned => member.assigned.push(range),
            Some(_) => {}
            None => members.push(PatchMember { name, kind: MemberKind::Assigned, range, assigned: vec![range], uses_super: false }),
        }
    }
    Patch { span, target: target.to_string(), import: imports.get(target).cloned(), class_name: String::new(), members }
}

/// The name of the class of a copy: a short one that the file does not use. It starts with `$`, which no class of Odoo does, so no
/// real class of the project has it (the text of a hover that names a real class is never taken for a name of a copy)
fn pick_class_name(source: &str, used: &[String]) -> Option<String> {
    ["$z", "$y", "$x", "$w", "$v", "$u", "$t", "$s", "$r", "$q", "$p", "$o"].iter()
        .find(|name| !used.iter().any(|u| u == *name) && !source.contains(**name))
        .map(|name| name.to_string())
}

/// The name a `this.name =` gets in the copy: another first character, so that the type of the member is not circular
pub fn alias(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some('_') => format!("X{}", chars.as_str()),
        Some(_) => format!("_{}", chars.as_str()),
        None => String::new(),
    }
}

/// Blank for UTF-16 units: a character of two units gives two spaces
fn blank_units(original: &str) -> String {
    let mut out = String::with_capacity(original.len());
    for c in original.chars() {
        match c {
            '\n' | '\r' => out.push(c),
            c => out.extend(std::iter::repeat_n(' ', c.len_utf16())),
        }
    }
    out
}

/// The head `patch(X.prototype, {` as `class $z extends X {`, with the line breaks where they are. `None` if the words do
/// not fit between the line breaks.
fn class_head(head: &str, class_name: &str, target: &str) -> Option<String> {
    let words = ["class", class_name, "extends", target, "{"];
    let lines: Vec<&str> = head.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut next = 0;
    for (index, line) in lines.iter().enumerate() {
        let carriage = line.ends_with('\r');
        let room = line.encode_utf16().count() - usize::from(carriage);
        let last = index + 1 == lines.len();
        let mut text = String::new();
        while next < words.len() {
            let add = if text.is_empty() { words[next].len() } else { words[next].len() + 1 };
            // the last line holds all that is left
            if text.len() + add > room {
                break;
            }
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(words[next]);
            next += 1;
            if !last && next < words.len() && text.len() + words[next].len() + 1 > room {
                break;
            }
        }
        if last && next < words.len() {
            return None;
        }
        // the `{` stays last: it is the last word of the last line
        let pad = room - text.len();
        out.push(format!("{text}{}{}", " ".repeat(pad), if carriage { "\r" } else { "" }));
    }
    (next == words.len()).then(|| out.join("\n"))
}

/// The next character of `source` from `at` that is not a space or a comment: `(offset, char)`
fn next_token(source: &str, mut at: usize) -> Option<(usize, char)> {
    let bytes = source.as_bytes();
    while at < bytes.len() {
        match bytes[at] {
            b' ' | b'\t' | b'\n' | b'\r' => at += 1,
            b'/' if bytes.get(at + 1) == Some(&b'/') => {
                at += source[at..].find('\n').unwrap_or(source.len() - at);
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                at += source[at + 2..].find("*/").map_or(source.len() - at, |end| end + 4);
            }
            _ => return source[at..].chars().next().map(|c| (at, c)),
        }
    }
    None
}

/// The edits that turn the properties of the literal into the members of a class: a separator that a class does not have, a value
/// that is a field, the alias of what a method assigns to `this`. `None` when a property cannot be written so.
fn body_edits(source: &str, object: &ObjectExpression<'_>, patch: &Patch) -> Option<Vec<Edit>> {
    let mut local: Vec<Edit> = vec![];
    // the properties: a separator that a class does not have, a value that is a field
    for property in &object.properties {
        let span = property.span();
        let (start, end) = (span.start as usize, span.end as usize);
        match property {
            ObjectPropertyKind::ObjectProperty(prop) if prop.kind != PropertyKind::Init || prop.method => {}
            ObjectPropertyKind::ObjectProperty(prop) if !prop.shorthand && key_name(&prop.key).is_some() => {
                // `name: value` is the field `name = value;`
                let key_end = prop.key.span().end as usize;
                match next_token(source, key_end + usize::from(prop.computed)) {
                    Some((colon, ':')) => {
                        local.push(Edit { range: range_of(colon as u32, colon as u32 + 1), original: ":".to_string(), text: "=".to_string() });
                    }
                    _ => return None,
                }
                if let Some((comma, ',')) = next_token(source, end) {
                    local.push(Edit { range: range_of(comma as u32, comma as u32 + 1), original: ",".to_string(), text: ";".to_string() });
                } else {
                    local.push(Edit { range: range_of(end as u32, end as u32), original: String::new(), text: String::new() });
                    local.pop();
                }
                continue;
            }
            _ => {
                // a spread, a shorthand: nothing a class can hold
                let original = source.get(start..end)?;
                local.push(Edit { range: range_of(start as u32, end as u32), original: original.to_string(), text: blank_units(original) });
            }
        }
        if let Some((comma, ',')) = next_token(source, end) {
            local.push(Edit { range: range_of(comma as u32, comma as u32 + 1), original: ",".to_string(), text: " ".to_string() });
        }
    }
    // the alias of what a method assigns to `this`
    for member in patch.members.iter().filter(|member| member.kind == MemberKind::Assigned) {
        for place in &member.assigned {
            let at = place.start().to_usize();
            let first = source.get(at..).and_then(|rest| rest.chars().next())?;
            if !first.is_ascii() {
                continue;
            }
            let new = alias(&member.name);
            local.push(Edit { range: range_of(at as u32, at as u32 + 1), original: first.to_string(), text: new[..1].to_string() });
        }
    }
    Some(local)
}

#[allow(clippy::too_many_arguments)]
fn copy_edits(source: &str, call_start: usize, object: &ObjectExpression<'_>, statement_end: usize, call_end: usize, target: &str, class_name: &str, patch: &Patch, edits: &mut Vec<Edit>) -> bool {
    let object_start = object.span.start as usize;
    let object_end = object.span.end as usize;
    let Some(head) = source.get(call_start..=object_start) else { return false };
    let Some(new_head) = class_head(head, class_name, target) else { return false };
    let mut local: Vec<Edit> = vec![Edit { range: range_of(call_start as u32, object_start as u32 + 1), original: head.to_string(), text: new_head }];
    local.extend(match body_edits(source, object, patch) { Some(edits) => edits, None => return false });
    // the end: `)` and `;` of the call
    let mut after = object_end;
    if let Some((comma, ',')) = next_token(source, after) {
        local.push(Edit { range: range_of(comma as u32, comma as u32 + 1), original: ",".to_string(), text: " ".to_string() });
        after = comma + 1;
    }
    let Some((close, ')')) = next_token(source, after) else { return false };
    if close + 1 > call_end {
        return false;
    }
    local.push(Edit { range: range_of(close as u32, close as u32 + 1), original: ")".to_string(), text: " ".to_string() });
    if statement_end > call_end && let Some(tail) = source.get(call_end..statement_end) && tail.trim() == ";" {
        let semicolon = call_end + tail.find(';').unwrap_or(0);
        local.push(Edit { range: range_of(semicolon as u32, semicolon as u32 + 1), original: ";".to_string(), text: " ".to_string() });
    }
    edits.extend(local);
    true
}

/// The text of the copy: the real text with `edits` and the `export` of the classes at the end
pub fn apply_edits(text: &str, edits: &[Edit], tails: &[Tail], exported: &[String]) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut at = 0;
    let mut sorted: Vec<&Edit> = edits.iter().collect();
    sorted.sort_by_key(|edit| edit.range.start());
    for edit in sorted {
        let (start, end) = (edit.range.start().to_usize(), edit.range.end().to_usize());
        if start < at || end > text.len() || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            continue;
        }
        out.push_str(&text[at..start]);
        out.push_str(&edit.text);
        at = end;
    }
    out.push_str(&text[at..]);
    for tail in tails {
        out.push_str(&tail.text);
    }
    if !exported.is_empty() {
        out.push_str(&format!("\nexport {{ {} }};\n", exported.join(", ")));
    }
    out
}

/// Parse `text` and give its class copy and its patches (for the tests, and for text that is not parsed yet)
pub fn class_copy(text: &str, path: &str) -> Option<(String, JsPatchFile)> {
    use oxc::allocator::Allocator;
    use oxc::parser::Parser;
    use oxc::span::SourceType;
    let allocator = Allocator::default();
    let source_type = SourceType::from_path(std::path::Path::new(path)).unwrap_or_default();
    let ret = Parser::new(&allocator, text, source_type).parse();
    if ret.fatal_error {
        return None;
    }
    let crate::core::file_mgr::ParsedJsImports { exports, import_bindings, reexports, .. } = crate::core::file_mgr::FileInfo::collect_js_imports(&ret.module_record);
    let file = extract(&ret.program, text, &exports, &import_bindings, &reexports);
    let copy = apply_edits(text, &file.edits, &file.tails, &file.exported);
    Some((copy, file))
}

// ———————————————————————————————————————————— the index ————————————————————————————————————————————

#[derive(Debug, Default, Clone)]
struct PatchRecord {
    file: JsPatchFile,
    /// The copy text, built when the file was indexed (empty when the file has no copy)
    copy: String,
    /// See [`JsPatchMgr::is_stale`]
    stale: bool,
}

/// The patch files of the project
#[derive(Debug, Default, Clone)]
pub struct JsPatchMgr {
    files: HashMap<String, PatchRecord>,
    /// Rises when a name or a class that a declaration shows changes, never for a position
    generation: u64,
    /// The files whose copy changed since [`Self::take_changed`]
    changed: Vec<String>,
}

impl JsPatchMgr {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The made-up names of the `this.x =` places of every copy
    pub fn alias_names(&self) -> HashSet<String> {
        let patches = || self.files.values().flat_map(|record| record.file.patches.iter());
        let mut names: HashSet<String> = patches().flat_map(|patch| patch.members.iter())
            .filter(|member| member.kind == MemberKind::Assigned).map(|member| alias(&member.name))
            .chain(patches().map(|patch| patch.class_name.clone()).filter(|name| !name.is_empty())).collect();
        // a name that a real class, member or patch has is the user's, whatever a copy makes of it
        for record in self.files.values() {
            for class in &record.file.classes {
                names.remove(&class.name);
                for member in &class.members {
                    names.remove(member);
                }
            }
            for patch in &record.file.patches {
                for member in &patch.members {
                    names.remove(&member.name);
                }
            }
        }
        names
    }

    /// Whether the file has a copy at all (a stale one too)
    pub fn has_copy_record(&self, path: &str) -> bool {
        self.files.get(path).is_some_and(|record| !record.file.exported.is_empty() && !is_test_file(path))
    }

    pub fn has_changes(&self) -> bool {
        !self.changed.is_empty()
    }

    pub fn take_changed(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.changed).into_iter()
            .filter_map(|path| self.files.get(&path).filter(|record| !record.file.exported.is_empty()).map(|record| (path, record.copy.clone())))
            .collect()
    }

    /// The text of `text` as the copy, for the file at `path`: the index of the last good text moved to this one
    pub fn index_file(&mut self, path: &str, text: &str, file: JsPatchFile) {
        if file.is_empty() && !self.files.contains_key(path) {
            return;
        }
        let copy = if file.exported.is_empty() { String::new() } else { apply_edits(text, &file.edits, &file.tails, &file.exported) };
        let previous = self.files.get(path);
        let facts_changed = previous.is_none_or(|record| record.file.facts != file.facts);
        let copy_changed = previous.is_none_or(|record| record.copy != copy);
        if file.is_empty() {
            self.files.remove(path);
        } else {
            self.files.insert(path.to_string(), PatchRecord { file, copy, stale: false });
        }
        if facts_changed {
            self.generation += 1;
        }
        if copy_changed {
            self.changed.push(path.to_string());
        }
    }

    /// The file did not parse: its records of the last good text move to the places they have in `text`, each by the edits
    /// before it (the common prefix and suffix of the two texts), not by the distance of the head of its patch. An edit whose
    /// text is not there any more is dropped (the change touched it). A copy is built again only when every head is still there;
    /// else the file is `stale`: its copy keeps its old text and answers nothing, until the file parses.
    pub fn keep_file(&mut self, path: &str, previous: Option<&str>, text: &str) {
        let Some(record) = self.files.get_mut(path) else { return };
        let fits = |range: TextRange, original: &str| text.get(range.start().to_usize()..range.end().to_usize()) == Some(original);
        let shift = |range: TextRange, delta: i64| -> TextRange {
            let at = |offset: TextSize| TextSize::new((i64::from(u32::from(offset)) + delta).max(0) as u32);
            TextRange::new(at(range.start()), at(range.end()))
        };
        let mut kept: Vec<Edit> = vec![];
        let mut lost_head = false;
        let old_edits = std::mem::take(&mut record.file.edits);
        // an edit belongs to the patch before it: the `)` and `;` that end the call are behind the literal
        let starts: Vec<TextSize> = record.file.patches.iter().map(|patch| patch.span.start()).collect();
        for patch in &mut record.file.patches {
            let head = old_edits.iter().find(|edit| edit.range.start() == patch.span.start() && edit.text.starts_with("class "));
            // how a place of this patch moves: by the edits before it, or, when the head is not where they say, by the distance of the head
            let mut delta: Option<i64> = None;
            if let Some(head) = head && !fits(moved(previous, text, head.range), &head.original) {
                match relocate(previous, text, head.range, |_, range| fits(range, &head.original), &head.original) {
                    Some(range) => delta = Some(i64::from(u32::from(range.start())) - i64::from(u32::from(head.range.start()))),
                    None => lost_head = true,
                }
            }
            let place = |range: TextRange| match delta {
                Some(delta) => shift(range, delta),
                // each end on its own: a change inside the range (lines added in a patch) moves the end behind it and not the start
                None => TextRange::new(
                    moved(previous, text, TextRange::empty(range.start())).start(),
                    moved(previous, text, TextRange::empty(range.end())).start().max(moved(previous, text, TextRange::empty(range.start())).start()),
                ),
            };
            let from = patch.span.start();
            let to = starts.iter().copied().filter(|start| *start > from).min().unwrap_or(TextSize::new(u32::MAX));
            for edit in old_edits.iter().filter(|edit| from <= edit.range.start() && edit.range.start() < to) {
                let range = place(edit.range);
                if fits(range, &edit.original) {
                    kept.push(Edit { range, ..edit.clone() });
                } else if edit.text.starts_with("class ") {
                    kept.push(edit.clone());
                }
            }
            patch.span = place(patch.span);
            for member in &mut patch.members {
                member.range = place(member.range);
                member.assigned.iter_mut().for_each(|at| *at = place(*at));
            }
        }
        record.file.edits = kept;
        // the bodies that are written again at the end: the literal and its edits move, the text and the lines are made again
        let mut tails = std::mem::take(&mut record.file.tails);
        let mut next_header = text.matches('\n').count() as u32 + 1;
        for tail in &mut tails {
            // the edit may be inside the literal: its two braces move on their own
            let (open, close) = (tail.object.start(), tail.object.end());
            let open = moved(previous, text, TextRange::at(open, TextSize::new(1)));
            let close = moved(previous, text, TextRange::new(close - TextSize::new(1), close));
            let object = TextRange::new(open.start(), close.end().max(open.start()));
            if text.get(object.start().to_usize()..).is_none_or(|rest| !rest.starts_with('{')) || text.get(..object.end().to_usize()).is_none_or(|head| !head.ends_with('}')) {
                lost_head = true;
                break;
            }
            let edits: Vec<Edit> = tail.edits.iter()
                .map(|edit| Edit { range: moved(previous, text, edit.range), ..edit.clone() })
                .filter(|edit| fits(edit.range, &edit.original))
                .collect();
            let Some(rendered) = render_tail(text, object, &edits, &tail.class_name, &tail.target) else {
                lost_head = true;
                break;
            };
            let (real_first, real_last) = body_lines(text, object);
            *tail = Tail { real_first, real_last, header: next_header, text: rendered, object, edits, class_name: tail.class_name.clone(), target: tail.target.clone() };
            next_header = tail.header + 1 + (tail.real_last - tail.real_first) + 1;
        }
        record.file.tails = tails;
        record.stale = lost_head;
        if !lost_head {
            let copy = apply_edits(text, &record.file.edits, &record.file.tails, &record.file.exported);
            if copy != record.copy {
                record.copy = copy;
                self.changed.push(path.to_string());
            }
        }
    }

    /// The copy of the file does not stand for its text now (the file does not parse and a head was lost)
    pub fn is_stale(&self, path: &str) -> bool {
        self.files.get(path).is_some_and(|record| record.stale)
    }

    pub fn forget_file(&mut self, path: &str) {
        if self.files.remove(path).is_some() {
            self.generation += 1;
            self.changed.push(path.to_string());
        }
    }

    pub fn copy_of(&self, path: &str) -> Option<&str> {
        self.files.get(path).filter(|record| !record.file.exported.is_empty() && !record.stale).map(|record| record.copy.as_str())
    }

    /// The patch files under one of `scope` (prefixes of directories), with a copy
    pub fn copies_in(&self, scope: &[String]) -> Vec<(&str, &str)> {
        let mut found: Vec<(&str, &str)> = self.files.iter()
            .filter(|(path, record)| !record.file.exported.is_empty() && !is_test_file(path) && scope.iter().any(|prefix| path.starts_with(prefix.as_str())))
            .map(|(path, record)| (path.as_str(), record.copy.as_str()))
            .collect();
        found.sort();
        found
    }

    pub fn patch_file(&self, path: &str) -> Option<&JsPatchFile> {
        self.files.get(path).map(|record| &record.file)
    }

    /// The class `name` that `importer` imports from `specifier`: its file and its record
    fn class_imported(&self, session: &SessionInfo, specifier: &str, name: &str, importer: &str) -> Option<(String, &ClassInfo)> {
        let path = resolve_import_specifier(session, specifier, importer)?;
        self.class_in_file(session, &path, name, 4)
    }

    /// The exported class `name` of the file `path`, or of a file that it re-exports (every `export ... from` is tried)
    fn class_in_file(&self, session: &SessionInfo, path: &str, name: &str, depth: u8) -> Option<(String, &ClassInfo)> {
        let record = &self.files.get(path)?.file;
        if let Some(class) = record.classes.iter().find(|class| class.name == name && class.exported) {
            return Some((path.to_string(), class));
        }
        if depth == 0 {
            return None;
        }
        record.reexports.iter().find_map(|(specifier, names)| {
            let local = if names.is_empty() {
                name.to_string()
            } else {
                names.iter().find(|(exported, _)| exported == name).map(|(_, local)| local.clone())?
            };
            let target = resolve_import_specifier(session, specifier, path)?;
            self.class_in_file(session, &target, &local, depth - 1)
        })
    }

    /// The patch files that patch a class of the file `class_file`
    pub fn patch_files_targeting(&self, session: &SessionInfo, class_file: &str) -> Vec<String> {
        let mut out: Vec<String> = self.files.iter()
            .filter(|(path, record)| record.file.patches.iter().any(|patch| self.target_file(session, path, patch).as_deref() == Some(class_file)))
            .map(|(path, _)| path.clone())
            .collect();
        out.sort();
        out
    }

    /// The names that `this` of a class of the file `path` has of itself: those of the classes of the file, of the classes that
    /// its patches patch, and of Owl. A name that is no member of them and that only patches of modules outside the scope add
    /// does not belong to `this.` there.
    pub fn native_names(&self, session: &SessionInfo, path: &str, scope: Option<&[String]>) -> Option<HashSet<String>> {
        // a file that has no class and no patch: nothing is known of `this`
        let record = self.files.get(path)?;
        let mut names: HashSet<String> = HashSet::default();
        // when a base cannot be followed (a mixin, a class that is not indexed, an object literal) any name may be its own: the names are all shown
        let mut complete = true;
        for class in &record.file.classes {
            let (found, whole) = self.chain_info(session, path, class);
            names.extend(found);
            complete &= whole;
        }
        for patch in &record.file.patches {
            names.extend(patch.members.iter().map(|member| member.name.clone()));
            let class = patch.import.as_ref().and_then(|import| match &import.kind {
                JsImportKind::Named(name) => self.class_imported(session, &import.specifier, name, path),
                JsImportKind::Default => None,
            });
            match class {
                Some((class_path, class)) => {
                    let (found, whole) = self.chain_info(session, &class_path, class);
                    names.extend(found);
                    complete &= whole;
                }
                None => complete = false,
            }
        }
        // what the patches of the module of the file add or assign is that module's own
        if let Some(scope) = scope && let Some(own) = scope.first() {
            for (file, other) in &self.files {
                if file.starts_with(own.as_str()) {
                    names.extend(other.file.patches.iter().flat_map(|patch| patch.members.iter().map(|member| member.name.clone())));
                }
            }
        }
        names.extend(OWL_NAMES.iter().map(|name| name.to_string()));
        complete.then_some(names)
    }

    /// Every name that a class of the file `path` has: its members, those of the classes it extends, and the names that
    /// patches of the file add. Not by class: the file is what is known of a rename.
    pub fn names_in_file(&self, session: &SessionInfo, path: &str) -> HashSet<String> {
        let mut names: HashSet<String> = HashSet::default();
        let Some(record) = self.files.get(path) else { return names };
        for class in &record.file.classes {
            names.extend(self.chain_names(session, path, class));
        }
        for patch in &record.file.patches {
            names.extend(patch.members.iter().map(|member| member.name.clone()));
        }
        names
    }

    /// The file of the class that `patch` of the file `path` patches
    pub fn target_file(&self, session: &SessionInfo, path: &str, patch: &Patch) -> Option<String> {
        let import = patch.import.as_ref()?;
        let JsImportKind::Named(name) = &import.kind else { return None };
        self.class_imported(session, &import.specifier, name, path).map(|(file, _)| file)
    }

    /// The patch files with a patch whose class cannot be found: any name may be added by them
    pub fn files_with_unresolved_patch(&self, session: &SessionInfo) -> Vec<String> {
        let mut out: Vec<String> = self.files.iter()
            .filter(|(path, record)| record.file.patches.iter().any(|patch| self.target_file(session, path, patch).is_none()))
            .map(|(path, _)| path.clone())
            .collect();
        out.sort();
        out
    }

    /// The names of the class and of the classes it extends
    pub fn chain_names(&self, session: &SessionInfo, start_path: &str, start: &ClassInfo) -> HashSet<String> {
        self.chain_info(session, start_path, start).0
    }

    /// The names of the class and of the classes it extends, and whether the chain ends at the root (a class with no base, or
    /// Owl's own): when it does not, a base that could not be followed may have more
    pub fn chain_info(&self, session: &SessionInfo, start_path: &str, start: &ClassInfo) -> (HashSet<String>, bool) {
        let mut names: HashSet<String> = start.members.clone();
        let (mut path, mut class) = (start_path.to_string(), start.clone());
        for _ in 0..16 {
            if class.opaque_super {
                return (names, false);
            }
            let next = if let Some(local) = &class.super_local {
                match self.files.get(&path).and_then(|record| record.file.classes.iter().find(|c| &c.name == local)) {
                    Some(c) => Some((path.clone(), c.clone())),
                    None => return (names, false),
                }
            } else if let Some(import) = &class.super_import {
                if import.specifier == "@odoo/owl" {
                    return (names, true);
                }
                match &import.kind {
                    JsImportKind::Named(name) => match self.class_imported(session, &import.specifier, name, &path) {
                        Some((p, c)) => Some((p, c.clone())),
                        None => return (names, false),
                    },
                    JsImportKind::Default => return (names, false),
                }
            } else {
                return (names, true);
            };
            let Some((next_path, next_class)) = next else { return (names, false) };
            names.extend(next_class.members.iter().cloned());
            path = next_path;
            class = next_class;
        }
        (names, false)
    }

    /// What the members document says, for the patch files under `scope`
    pub fn declarations(&self, session: &SessionInfo, scope: &[String]) -> Declarations {
        let mut paths: Vec<&String> = self.files.keys().filter(|path| !is_test_file(path) && scope.iter().any(|prefix| path.starts_with(prefix.as_str()))).collect();
        paths.sort();
        // per class (file of the class, name): the names declared so far
        let mut declared: Vec<(String, String, Vec<Declared>)> = vec![];
        let mut chains: HashMap<(String, String), (HashSet<String>, bool)> = HashMap::default();
        // where a name that a patch added sits: (class key, name) -> (slot, item)
        let mut added: HashMap<(String, String, String), (usize, usize)> = HashMap::default();
        for path in paths {
            let record = &self.files[path];
            for patch in record.file.patches.iter().filter(|patch| !patch.class_name.is_empty()) {
                let Some(import) = &patch.import else { continue };
                let JsImportKind::Named(name) = &import.kind else { continue };
                let Some((class_path, class)) = self.class_imported(session, &import.specifier, name, path) else { continue };
                let key = (class_path.clone(), class.name.clone());
                let (chain, complete) = chains.entry(key.clone()).or_insert_with(|| {
                    let (mut chain, complete) = self.chain_info(session, &class_path, class);
                    chain.extend(OWL_NAMES.iter().map(|name| name.to_string()));
                    (chain, complete)
                }).clone();
                let slot = match declared.iter().position(|(p, n, _)| *p == key.0 && *n == key.1) {
                    Some(index) => index,
                    None => {
                        declared.push((key.0.clone(), key.1.clone(), vec![]));
                        declared.len() - 1
                    }
                };
                for member in &patch.members {
                    // a base that could not be followed may have the name already, and nothing tells it: nothing is declared
                    if !complete {
                        continue;
                    }
                    let copy_member = if member.kind == MemberKind::Assigned { alias(&member.name) } else { member.name.clone() };
                    let slot_key = (key.0.clone(), key.1.clone(), member.name.clone());
                    if let Some((at_slot, at_item)) = added.get(&slot_key).copied() {
                        // another module (or another patch) adds the name too: both stay reachable, through a union
                        let first = &mut declared[at_slot].2[at_item];
                        if !(first.file == *path && first.copy_class == patch.class_name) && !first.others.iter().any(|o| o.file == *path && o.copy_class == patch.class_name) {
                            first.others.push(Other { file: path.clone(), copy_class: patch.class_name.clone(), copy_member });
                        }
                        continue;
                    }
                    if chain.contains(&member.name) {
                        continue;
                    }
                    added.insert(slot_key, (slot, declared[slot].2.len()));
                    declared[slot].2.push(Declared {
                        name: member.name.clone(),
                        file: path.clone(),
                        copy_class: patch.class_name.clone(),
                        copy_member,
                        range: member.range,
                        others: vec![],
                    });
                }
            }
        }
        declared.retain(|(_, _, items)| !items.is_empty());
        Declarations { classes: declared.into_iter().map(|(path, class, items)| DeclaredClass { path, class, items }).collect() }
    }
}

/// A second patch that adds the name of a [`Declared`]
#[derive(Debug, Clone)]
pub struct Other {
    pub file: String,
    pub copy_class: String,
    pub copy_member: String,
}

#[derive(Debug, Clone)]
pub struct Declared {
    pub name: String,
    /// The patch file that adds it
    pub file: String,
    pub copy_class: String,
    pub copy_member: String,
    pub range: TextRange,
    /// The other patches that add the same name to the class: the type is the union of all
    pub others: Vec<Other>,
}

#[derive(Debug, Clone)]
pub struct DeclaredClass {
    /// The file of the class
    pub path: String,
    pub class: String,
    pub items: Vec<Declared>,
}

#[derive(Debug, Clone, Default)]
pub struct Declarations {
    pub classes: Vec<DeclaredClass>,
}

/// The module directory of a path: the part before `/static/`
pub fn module_dir(path: &str) -> Option<&str> {
    path.rfind("/static/").map(|at| &path[..at])
}

fn module_name(path: &str) -> &str {
    module_dir(path).and_then(|dir| dir.rsplit('/').next()).unwrap_or("")
}

/// The members document, the added names with the directories of the modules that add them, and the line of each member
/// as `(line, patch file, name)`
pub type Rendered = (String, HashMap<String, Vec<String>>, Vec<MemberLine>);

/// A line of the members document: the patch file, the class of the copy and the name that the line declares. A line has
/// one entry per patch that adds the name.
pub type MemberLine = (u32, String, String, String);

impl Declarations {
    /// The patch files whose copies the members document reads
    pub fn files(&self) -> HashSet<String> {
        let mut files = HashSet::default();
        for class in &self.classes {
            for item in &class.items {
                files.insert(item.file.clone());
                files.extend(item.others.iter().map(|other| other.file.clone()));
            }
        }
        files
    }

    /// The text of the members document, and what the completion needs: the added names with the module directories
    /// that add them
    pub fn render(&self) -> Rendered {
        let mut text = String::from("// odoo-ls: generated from the patches of the modules opened, do not edit.\nexport {};\n");
        let mut added: HashMap<String, Vec<String>> = HashMap::default();
        let mut lines: Vec<MemberLine> = vec![];
        let mut line = 2u32;
        fn push(text: &mut String, line: &mut u32, piece: String) {
            *line += piece.matches('\n').count() as u32;
            text.push_str(&piece);
        }
        for class in &self.classes {
            push(&mut text, &mut line, format!("declare module {} {{\n    interface {} {{\n", json_string(&class.path), class.class));
            for item in &class.items {
                let module = module_name(&item.file);
                push(&mut text, &mut line, format!("        /** Added by `patch()` in module `{module}` ({}). */\n", item.file.rsplit('/').next().unwrap_or_default().replace(['*', '\n', '\r'], "")));
                lines.push((line, item.file.clone(), item.copy_class.clone(), item.name.clone()));
                let mut ty = format!("import({}).{}[{}]", json_string(&copy_path(&item.file)), item.copy_class, json_string(&item.copy_member));
                for other in &item.others {
                    lines.push((line, other.file.clone(), other.copy_class.clone(), item.name.clone()));
                    ty.push_str(&format!(" | import({}).{}[{}]", json_string(&copy_path(&other.file)), other.copy_class, json_string(&other.copy_member)));
                    if let Some(dir) = module_dir(&other.file) {
                        added.entry(item.name.clone()).or_default().push(format!("{dir}/"));
                    }
                }
                push(&mut text, &mut line, format!("        {}: {ty};\n", quoted(&item.name)));
                if let Some(dir) = module_dir(&item.file) {
                    added.entry(item.name.clone()).or_default().push(format!("{dir}/"));
                }
            }
            push(&mut text, &mut line, "    }\n}\n".to_string());
        }
        (text, added, lines)
    }
}

fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// `name` as the key of an object type: in quotes only if it is no identifier
pub(crate) fn quoted(name: &str) -> String {
    let plain = !name.is_empty()
        && name.chars().all(|c| c.is_alphabetic() || c.is_ascii_digit() || c == '_' || c == '$')
        && !name.starts_with(|c: char| c.is_ascii_digit());
    if plain { name.to_string() } else { json_string(name) }
}

/// A request that reads the patches of files that are not open (references, rename, implementations) needs every copy of the scope:
/// they are sent now, once, and stay.
pub fn need_all_copies(session: &mut SessionInfo) {
    let new = session.sync_odoo.tsserver_bridge.as_mut().is_some_and(|bridge| bridge.want_all_copies());
    if new {
        sync(session);
        if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
            bridge.commit_staged_roots();
        }
    }
}

/// Send what TypeScript needs of the patches: the members document and the copies of the scope, and the copies that were
/// edited since. Called wherever the declarations are synced; costs one comparison when nothing changed.
pub fn sync(session: &mut SessionInfo) {
    let generation = session.sync_odoo.js_patches.generation();
    let changed = session.sync_odoo.js_patches.has_changes();
    let Some(bridge) = session.sync_odoo.tsserver_bridge.as_ref() else { return };
    let to_send = bridge.patches_to_send(generation);
    if to_send.is_none() && !changed {
        return;
    }
    if let Some((key, scope)) = to_send {
        let (members, added, lines, copies) = if key.2 {
            ("// odoo-ls: no members with ts_check.\nexport {};\n".to_string(), HashMap::default(), vec![], vec![])
        } else {
            let mgr = &session.sync_odoo.js_patches;
            let declarations = mgr.declarations(session, &scope);
            let (text, added, lines) = declarations.render();
            let referenced = declarations.files();
            let all = session.sync_odoo.tsserver_bridge.as_ref().is_some_and(|bridge| bridge.wants_all_copies());
            // the copies that the members document reads, and those of the files that are open; every one when a request needs them all
            let copies = mgr.copies_in(&scope).into_iter()
                .filter(|(path, _)| all || referenced.contains(*path) || session.sync_odoo.tsserver_bridge.as_ref().is_some_and(|bridge| bridge.is_open(path)))
                .map(|(path, copy)| (path.to_string(), copy.to_string())).collect();
            (text, added, lines, copies)
        };
        let aliases = session.sync_odoo.js_patches.alias_names();
        if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
            bridge.set_alias_names(aliases);
            bridge.set_patch_docs(members, added, lines, copies, key);
        }
    }
    // the copy of a file that is open is there when the file is: created on open, not with the scope
    let wanted: Vec<(String, String)> = match session.sync_odoo.tsserver_bridge.as_ref() {
        Some(bridge) if !bridge.members_off() => {
            let all = bridge.wants_all_copies();
            let mgr = &session.sync_odoo.js_patches;
            let scope = bridge.declaration_scope();
            mgr.copies_in(&scope).into_iter()
                .filter(|(path, _)| !bridge.has_copy(path) && (all || bridge.is_open(path)))
                .map(|(path, copy)| (path.to_string(), copy.to_string())).collect()
        }
        _ => vec![],
    };
    if !wanted.is_empty() && let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
        for (path, copy) in wanted {
            bridge.set_copy_text(&path, copy);
        }
    }
    let edited = session.sync_odoo.js_patches.take_changed();
    // a file that has no patch left, or is gone: its copy is closed
    if changed {
        let gone: Vec<String> = session.sync_odoo.tsserver_bridge.as_ref().map(|bridge| bridge.copy_paths()).unwrap_or_default().into_iter()
            .filter_map(|copy| real_path_of_copy(&copy))
            .filter(|real| !session.sync_odoo.js_patches.has_copy_record(real))
            .collect();
        if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
            for real in gone {
                bridge.drop_copy(&real);
            }
        }
    }
    if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
        for (path, copy) in edited {
            if bridge.has_copy(&path) {
                bridge.set_copy_text(&path, copy);
            }
        }
    }
}

/// Where a place of a generated document is in the real files. `None`: it is no document of the patches or of the props
/// (`owl_props`). `Some(None)`: it is one, and the place is nowhere in a real file. A class copy has the real text at the same positions.
pub fn real_location(session: &SessionInfo, loc: &crate::core::tsserver_bridge::TsLocation) -> Option<Option<crate::core::tsserver_bridge::TsLocation>> {
    let (path, sl, sc, el, ec) = (loc.0.as_str(), loc.1, loc.2, loc.3, loc.4);
    if let Some(real) = real_path_of_copy(path) {
        // a copy that does not stand for the text of its file places nothing
        let Some(copy) = session.sync_odoo.js_patches.copy_of(&real) else { return Some(None) };
        let Some(cut) = copy.rfind("\nexport {") else { return Some(None) };
        let before = &copy[..cut];
        let last_line = before.matches('\n').count() as u32;
        let last_start = before.rfind('\n').map_or(0, |at| at + 1);
        let last_column = before[last_start..].encode_utf16().count() as u32;
        let outside = |line: u32, column: u32| line > last_line || (line == last_line && column > last_column);
        if outside(sl, sc) {
            return Some(None);
        }
        // the body of a patch that is a variable is written again at the end: its lines are those of the real file shifted
        let tails = session.sync_odoo.js_patches.patch_file(&real).map(|record| record.tails.clone()).unwrap_or_default();
        if let Some(first) = tails.first() && sl >= first.header {
            let (Some(start), Some(end)) = (tails.iter().find_map(|tail| tail.to_real(sl)), tails.iter().find_map(|tail| tail.to_real(el))) else { return Some(None) };
            return Some(Some((real, start, sc, end, ec)));
        }
        return Some(Some((real, sl, sc, el.min(last_line), if el > last_line { last_column } else { ec })));
    }
    if is_members_doc_path(path) {
        let bridge = session.sync_odoo.tsserver_bridge.as_ref()?;
        let Some(&(file, class, name)) = bridge.members_at_line(sl).first() else { return Some(None) };
        let record = session.sync_odoo.js_patches.patch_file(file)?;
        let member = record.patches.iter().filter(|patch| patch.class_name == class).flat_map(|patch| &patch.members).find(|member| member.name == name)?;
        let file_info = session.file_mgr().get_file_info(file);
        let text = match file_info.and_then(|fi| session.file_mgr()[fi].text_document().map(|td| td.contents().to_string())) {
            Some(text) => text,
            None => std::fs::read_to_string(file).ok()?,
        };
        let range = crate::features::owl_virtual::byte_range_to_lsp_range(&text, member.range.start().to_usize()..member.range.end().to_usize(), ruff_source_file::PositionEncoding::Utf16);
        return Some(Some((file.to_string(), range.start.line, range.start.character, range.end.line, range.end.character)));
    }
    if crate::features::owl_props::is_props_doc_path(path) {
        return Some(crate::features::owl_props::real_place(session, loc));
    }
    None
}

/// The place of a range of a real file, as TypeScript words it
fn place_of_range(session: &mut SessionInfo, file: &str, range: TextRange) -> Option<crate::core::tsserver_bridge::TsLocation> {
    let text = crate::features::owl_virtual::read_real_js(session, file)?;
    let at = crate::features::owl_virtual::byte_range_to_lsp_range(&text, range.start().to_usize()..range.end().to_usize(), ruff_source_file::PositionEncoding::Utf16);
    Some((file.to_string(), at.start.line, at.start.character, at.end.line, at.end.character))
}

/// What a patch has at a place of its file: the member whose name is at `offset`, with the file of the class the patch patches
pub struct PatchSite {
    pub file: String,
    pub name: String,
    /// The file of the class that is patched
    pub class_file: Option<String>,
    /// The places of `this.name =` of the patch
    pub assigned: Vec<TextRange>,
    pub in_copy: bool,
}

pub fn site_at(session: &SessionInfo, path: &str, offset: usize) -> Option<PatchSite> {
    let record = session.sync_odoo.js_patches.patch_file(path)?;
    let at = TextSize::new(offset as u32);
    for patch in &record.patches {
        let Some(member) = patch.members.iter().find(|member| member.range.start() <= at && at <= member.range.end() || member.assigned.iter().any(|place| place.start() <= at && at <= place.end())) else { continue };
        return Some(PatchSite { file: path.to_string(), name: member.name.clone(), class_file: session.sync_odoo.js_patches.target_file(session, path, patch), assigned: member.assigned.clone(), in_copy: !patch.class_name.is_empty() });
    }
    None
}

/// The site of the member of the members document that TypeScript means at `line`
pub fn site_of_members_line(session: &SessionInfo, line: u32) -> Option<PatchSite> {
    let bridge = session.sync_odoo.tsserver_bridge.as_ref()?;
    let &(file, class, name) = bridge.members_at_line(line).first()?;
    let record = session.sync_odoo.js_patches.patch_file(file)?;
    let patch = record.patches.iter().find(|patch| patch.class_name == class && patch.members.iter().any(|member| member.name == name))?;
    let member = patch.members.iter().find(|member| member.name == name)?;
    Some(PatchSite { file: file.to_string(), name: name.to_string(), class_file: session.sync_odoo.js_patches.target_file(session, file, patch), assigned: member.assigned.clone(), in_copy: !patch.class_name.is_empty() })
}

/// The other places that define the member the members document declares at `loc`: the other patches that add the name
pub fn other_definitions(session: &mut SessionInfo, loc: &crate::core::tsserver_bridge::TsLocation) -> Vec<crate::core::tsserver_bridge::TsLocation> {
    if !is_members_doc_path(&loc.0) {
        return vec![];
    }
    let Some(bridge) = session.sync_odoo.tsserver_bridge.as_ref() else { return vec![] };
    let rest: Vec<(String, String, String)> = bridge.members_at_line(loc.1).into_iter().skip(1).map(|(f, c, n)| (f.to_string(), c.to_string(), n.to_string())).collect();
    let mut out = vec![];
    for (file, class, name) in rest {
        let range = session.sync_odoo.js_patches.patch_file(&file)
            .and_then(|record| record.patches.iter().filter(|patch| patch.class_name == class).flat_map(|patch| &patch.members).find(|member| member.name == name).map(|member| member.range));
        if let Some(range) = range && let Some(place) = place_of_range(session, &file, range) {
            out.push(place);
        }
    }
    out
}

/// The place in the members document where the member `name` that the patch file `file` adds is declared
pub fn members_doc_position(session: &SessionInfo, file: &str, name: &str) -> Option<crate::core::tsserver_bridge::TsLocation> {
    let bridge = session.sync_odoo.tsserver_bridge.as_ref()?;
    let line = bridge.member_line_of(file, name)?;
    let column = 8 + u32::from(quoted(name).starts_with('"'));
    Some((bridge.members_doc_path().to_string(), line, column, line, column + name.encode_utf16().count() as u32))
}

/// The places of `this.name =` of a site, in its file
pub fn assigned_places(session: &mut SessionInfo, site: &PatchSite) -> Vec<crate::core::tsserver_bridge::TsLocation> {
    site.assigned.iter().filter_map(|range| place_of_range(session, &site.file, *range)).collect()
}

/// Whether a place of a real file is the name of a member of a patch (or of a `this.x =` of it)
pub fn is_member_place(session: &SessionInfo, place: &crate::core::tsserver_bridge::TsLocation) -> bool {
    let Some(record) = session.sync_odoo.js_patches.patch_file(&place.0) else { return true };
    let Some(text) = session.file_mgr().get_file_info(&place.0).and_then(|fi| session.file_mgr()[fi].text_document().map(|td| td.contents().to_string())).or_else(|| std::fs::read_to_string(&place.0).ok()) else { return true };
    let index = ruff_source_file::LineIndex::from_source_text(&text);
    let start = crate::core::file_mgr::position_to_offset_with_line_index(&index, &text, place.1, place.2, ruff_source_file::PositionEncoding::Utf16);
    let at = TextSize::new(start as u32);
    let inside_patch = record.patches.iter().any(|patch| patch.span.start() <= at && at <= patch.span.end());
    !inside_patch || record.patches.iter().flat_map(|patch| &patch.members).any(|member| member.range.start() <= at && at <= member.range.end())
}

/// The text of a hover or of the details of a completion with no name that the copies made up: `$z.name` is `Class.name` (the
/// class that the patch of `file` patches; no class when there is none), `$z` alone is that class or `this`, and the alias
/// of an assigned member is its name.
pub fn clean_names(session: &SessionInfo, file: Option<&str>, text: &str) -> String {
    let mgr = &session.sync_odoo.js_patches;
    // the names that the copies of the project use, and the aliases of their assigned members
    let mut classes: HashMap<String, Option<String>> = HashMap::default();
    let mut aliases: HashMap<String, String> = HashMap::default();
    for (path, record) in &mgr.files {
        for patch in record.file.patches.iter().filter(|patch| !patch.class_name.is_empty()) {
            let target = (Some(path.as_str()) == file).then(|| patch.target.clone());
            classes.entry(patch.class_name.clone()).or_insert(target);
            for member in patch.members.iter().filter(|member| member.kind == MemberKind::Assigned) {
                aliases.entry(alias(&member.name)).or_insert_with(|| member.name.clone());
            }
        }
    }
    // a name that a real class, member or patch has is the user's: never rewritten, in whatever file the hover is
    let real = {
        let mut real: HashSet<&str> = HashSet::default();
        for record in mgr.files.values() {
            for class in &record.file.classes {
                real.insert(class.name.as_str());
                real.extend(class.members.iter().map(String::as_str));
            }
            for patch in &record.file.patches {
                real.extend(patch.members.iter().map(|member| member.name.as_str()));
            }
        }
        real
    };
    classes.retain(|name, _| !real.contains(name.as_str()));
    aliases.retain(|name, _| !real.contains(name.as_str()));
    if classes.is_empty() && aliases.is_empty() {
        return text.to_string();
    }
    // a class of the file itself that has the name of a copy is the user's own
    let source = file.and_then(|file| {
        session.file_mgr().get_file_info(file).and_then(|fi| session.file_mgr()[fi].text_document().map(|td| td.contents().to_string())).or_else(|| std::fs::read_to_string(file).ok())
    }).unwrap_or_default();
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let clean_code = |code: &str| -> String {
        let mut out = String::with_capacity(code.len());
        let mut rest = code;
        while let Some(first) = rest.chars().next() {
            if is_word(first) && !out.chars().next_back().is_some_and(is_word) {
                let end = rest.char_indices().find(|(_, c)| !is_word(*c)).map_or(rest.len(), |(at, _)| at);
                let word = &rest[..end];
                let tail = &rest[end..];
                let after_dot = out.ends_with('.');
                if let Some(target) = classes.get(word).filter(|_| !source.contains(&format!("class {word}"))) {
                    if let Some(after) = tail.strip_prefix('.') {
                        if let Some(class) = target {
                            out.push_str(class);
                            out.push('.');
                        }
                        rest = after;
                        continue;
                    }
                    out.push_str(target.as_deref().unwrap_or("this"));
                    rest = tail;
                    continue;
                }
                if after_dot && let Some(name) = aliases.get(word) {
                    out.push_str(name);
                    rest = tail;
                    continue;
                }
                out.push_str(word);
                rest = tail;
                continue;
            }
            out.push(first);
            rest = &rest[first.len_utf8()..];
        }
        out
    };
    // a text with no fence (the detail of a completion) is code; else only the fenced code, never the documentation
    if !text.contains("```") {
        return clean_code(text);
    }
    let mut result = String::with_capacity(text.len());
    let mut in_code = false;
    for (index, part) in text.split("```").enumerate() {
        if index > 0 {
            result.push_str("```");
        }
        if in_code { result.push_str(&clean_code(part)) } else { result.push_str(part) }
        in_code = !in_code;
    }
    result
}

/// The place of the copy that stands for the place `(line, character)` of the real file `path`: the same, except in the body of a
/// patch that is a variable, which the copy writes again at its end
pub fn to_copy_position(session: &SessionInfo, path: &str, line: u32, character: u32) -> (u32, u32) {
    let Some(record) = session.sync_odoo.js_patches.patch_file(path) else { return (line, character) };
    match record.tails.iter().find_map(|tail| tail.to_copy(line)) {
        Some(copy_line) => (copy_line, character),
        None => (line, character),
    }
}

/// The class copy that stands for `path` at the cursor, if the cursor is inside a patch that has one and TypeScript has
/// the copy. The copy has the real text at the same positions.
pub fn copy_at_cursor(session: &SessionInfo, file_info: crate::core::file_mgr::FileInfoKey, line: u32, character: u32) -> Option<String> {
    let file = &session.file_mgr()[file_info];
    let path = file.uri.clone();
    let record = session.sync_odoo.js_patches.patch_file(&path)?;
    if session.sync_odoo.js_patches.is_stale(&path) {
        return None;
    }
    let offset = file.position_to_offset(line, character, session.sync_odoo.encoding);
    let inside = record.patches.iter().any(|patch| !patch.class_name.is_empty() && patch.span.start().to_usize() <= offset && offset <= patch.span.end().to_usize());
    if !inside || !session.sync_odoo.tsserver_bridge.as_ref()?.has_copy(&path) {
        return None;
    }
    Some(copy_path(&path))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "/** @odoo-module **/\nimport { patch } from \"@web/core/utils/patch\";\nimport { Parent } from \"@m/parent\";\n\npatch(Parent.prototype, {\n    setup() {\n        super.setup(...arguments);\n        this.extraState = { open: true };\n    },\n    get late() {\n        return this.state.count;\n    },\n    value: 3,\n    arrow: () => 1,\n});\n";

    fn lines(text: &str) -> Vec<usize> {
        text.char_indices().filter(|(_, c)| *c == '\n').map(|(at, _)| at).collect()
    }

    fn units(text: &str) -> usize {
        text.encode_utf16().count()
    }

    const VAR_PATCH: &str = "import { patch } from \"@web/core/utils/patch\";\nimport { Parent } from \"@m/parent\";\n\nconst varPatch = {\n    setup() {\n        super.setup(...arguments);\n        this.varState = { n: 1 };\n    },\n    varMethod(y) {\n        return y;\n    },\n};\npatch(Parent.prototype, varPatch);\n\nfunction makePatch() {\n    return {\n        fnMethod(z) {\n            return z;\n        },\n    };\n}\npatch(Parent.prototype, makePatch());\n";

    #[test]
    fn a_patch_that_is_a_variable_or_a_function_result_gets_its_body_at_the_end() {
        let (copy, file) = class_copy(VAR_PATCH, "/m/static/src/v.js").unwrap();
        assert_eq!(file.patches.len(), 2);
        assert_eq!(file.tails.len(), 2, "{copy}");
        let lines: Vec<&str> = copy.lines().collect();
        for tail in &file.tails {
            let real: Vec<&str> = VAR_PATCH.lines().collect();
            for line in tail.real_first..=tail.real_last {
                let copied = lines[tail.to_copy(line).unwrap() as usize];
                assert!(!copied.trim().is_empty() || real[line as usize].trim().is_empty(), "{line}: {copied:?} {copy}");
                assert_eq!(tail.to_real(tail.to_copy(line).unwrap()), Some(line));
            }
            assert!(lines[tail.header as usize].starts_with("class $"), "{copy}");
        }
        assert!(copy.contains("export { $z, $y };"), "{copy}");
    }

    #[test]
    fn a_patch_becomes_a_class_with_the_same_length_and_line_breaks() {
        let (copy, file) = class_copy(PATCH, "/m/static/src/p.js").unwrap();
        assert_eq!(file.patches.len(), 1);
        assert_eq!(file.patches[0].target, "Parent");
        let names: Vec<(&str, MemberKind)> = file.patches[0].members.iter().map(|m| (m.name.as_str(), m.kind)).collect();
        assert_eq!(names, [("setup", MemberKind::Method), ("late", MemberKind::Getter), ("value", MemberKind::Value), ("arrow", MemberKind::Value), ("extraState", MemberKind::Assigned)]);
        let (body, exported) = copy.split_at(copy.find("\nexport {").unwrap());
        assert_eq!(exported, "\nexport { $z };\n");
        assert_eq!(units(body), units(PATCH));
        assert_eq!(lines(body), lines(PATCH));
        assert!(body.contains("class $z extends Parent {"), "{body}");
        assert!(body.contains("this._xtraState = "), "{body}");
        assert!(body.contains("value= 3;") && body.contains("arrow= () => 1;"), "{body}");
        assert!(!body.contains("},"), "{body}");
        // the class parses
        let (_, again) = class_copy(&copy, "/m/static/src/p.js").unwrap();
        assert!(again.classes.iter().any(|c| c.name == "$z" && c.members.contains("_xtraState")), "{:?}", again.classes);
    }

    #[test]
    fn a_head_with_line_breaks_keeps_them() {
        let text = "import { patch } from \"@web/core/utils/patch\";\nimport { Parent } from \"@m/parent\";\npatch(\n    Parent.prototype,\n    {\n        f() {},\n    },\n);\n";
        let (copy, file) = class_copy(text, "/m/static/src/p.js").unwrap();
        assert_eq!(file.exported, ["$z"]);
        let body = &copy[..copy.find("\nexport {").unwrap()];
        assert_eq!(lines(body), lines(text));
        assert_eq!(units(body), units(text));
        assert!(body.contains("class") && body.contains("extends Parent") && !body.contains("patch("), "{body}");
        // a head that is too short for the words has no copy
        let tight = "import { patch } from \"@web/core/utils/patch\";\nimport { Parent } from \"@m/parent\";\npatch(Parent.prototype,{f() {}});\n";
        assert!(class_copy(tight, "/m/static/src/p.js").unwrap().1.exported.is_empty());
    }

    #[test]
    fn a_name_the_file_uses_is_not_taken_for_the_class_and_non_ascii_text_keeps_the_units() {
        let text = "import { patch } from \"@web/core/utils/patch\";\nimport { Parent } from \"@m/parent\";\n// $z 日本語 😀\npatch(Parent.prototype, {\n    f() { return \"日本😀\"; },\n});\n";
        let (copy, file) = class_copy(text, "/m/static/src/p.js").unwrap();
        assert_eq!(file.exported, ["$y"]);
        let body = &copy[..copy.find("\nexport {").unwrap()];
        assert_eq!(units(body), units(text));
        assert_eq!(lines(body), lines(text));
    }

    #[test]
    fn crlf_and_every_cut_of_the_text_keep_their_shape() {
        let crlf = PATCH.replace('\n', "\r\n");
        let (copy, _) = class_copy(&crlf, "/m/static/src/p.js").unwrap();
        let body = &copy[..copy.find("\r\nexport {").unwrap_or_else(|| copy.find("\nexport {").unwrap())];
        assert_eq!(units(body), units(&crlf));
        for cut in 0..PATCH.len() {
            if !PATCH.is_char_boundary(cut) {
                continue;
            }
            if let Some((copy, file)) = class_copy(&PATCH[..cut], "/m/static/src/p.js") {
                let at = copy.find("\nexport {").unwrap_or(copy.len());
                if file.exported.is_empty() {
                    assert_eq!(copy.len(), cut);
                } else {
                    assert_eq!(units(&copy[..at]), units(&PATCH[..cut]), "cut {cut}");
                }
            }
        }
    }

    #[test]
    fn the_alias_changes_the_first_character() {
        assert_eq!(alias("extraState"), "_xtraState");
        assert_eq!(alias("_x"), "Xx");
    }

    #[test]
    fn the_classes_of_a_file_have_their_members_and_parents() {
        let text = "import { Parent } from \"@m/parent\";\nexport class Child extends Parent {\n    a = 1;\n    setup() { this.b = 2; }\n    get c() { return 1; }\n}\nclass Local extends Child {}\n";
        let (_, file) = class_copy(text, "/m/static/src/c.js").unwrap();
        let child = file.classes.iter().find(|c| c.name == "Child").unwrap();
        assert_eq!(child.super_import.as_ref().map(|i| i.specifier.as_str()), Some("@m/parent"));
        let mut names: Vec<&String> = child.members.iter().collect();
        names.sort();
        assert_eq!(names, ["a", "b", "c", "setup"]);
        assert_eq!(file.classes.iter().find(|c| c.name == "Local").unwrap().super_local.as_deref(), Some("Child"));
    }

    #[test]
    fn a_broken_file_keeps_its_edits_moved() {
        let mut mgr = JsPatchMgr::default();
        let (_, file) = class_copy(PATCH, "/m/static/src/p.js").unwrap();
        mgr.index_file("/m/static/src/p.js", PATCH, file);
        let broken = format!("// one\n// two\n{}", PATCH.replace("        return this.state.count;\n    },\n    value: 3,\n    arrow: () => 1,\n});\n", "        return this.state.co"));
        mgr.keep_file("/m/static/src/p.js", Some(PATCH), &broken);
        let copy = mgr.copy_of("/m/static/src/p.js").unwrap();
        assert!(copy.contains("class $z extends Parent {"), "{copy}");
        assert_eq!(copy.find("class $z").unwrap(), broken.find("patch(Parent").unwrap());
    }

    #[test]
    fn a_broken_file_keeps_the_tail_of_a_variable_patch() {
        let mut mgr = JsPatchMgr::default();
        let path = "/m/static/src/v.js";
        let (_, file) = class_copy(VAR_PATCH, path).unwrap();
        mgr.index_file(path, VAR_PATCH, file);
        let broken = VAR_PATCH.replacen("    varMethod(y) {", "    fresh() {\n        this.\n    },\n    varMethod(y) {", 1);
        mgr.keep_file(path, Some(VAR_PATCH), &broken);
        assert!(!mgr.is_stale(path));
        let copy = mgr.copy_of(path).unwrap();
        assert!(copy.contains("this.\n    },") && copy.matches("class $").count() == 2, "{copy}");
    }

    #[test]
    fn lines_added_at_the_end_of_a_patch_stay_inside_it_while_the_file_is_broken() {
        let source = "import { patch } from \"@web/core/utils/patch\";\nimport { Missing } from \"./no_such_file\";\n\npatch(Missing.prototype, {\n    own() {\n        return 1;\n    },\n    other() {\n        return 1;\n    },\n});\n";
        let mut mgr = JsPatchMgr::default();
        let path = "/m/static/src/u.js";
        let (_, file) = class_copy(source, path).unwrap();
        mgr.index_file(path, source, file);
        let broken = source.replacen("        return 1;\n    },\n});", "        const total = this.own();\n        total.\n    },\n});", 1);
        mgr.keep_file(path, Some(source), &broken);
        assert!(!mgr.is_stale(path));
        let record = mgr.patch_file(path).unwrap();
        let end = broken.rfind("});").unwrap() + 1;
        assert!(record.patches.iter().any(|patch| patch.span.end().to_usize() == end), "{:?} vs {end}", record.patches.iter().map(|patch| patch.span).collect::<Vec<_>>());
        let copy = mgr.copy_of(path).unwrap();
        assert!(!copy.contains("});"), "{copy}");
    }

    #[test]
    fn the_declarations_say_names_only() {
        let (_, a) = class_copy(PATCH, "/m/static/src/p.js").unwrap();
        let (_, b) = class_copy(&PATCH.replace("open: true", "open: false"), "/m/static/src/p.js").unwrap();
        assert_eq!(a.facts, b.facts);
        let (_, c) = class_copy(&PATCH.replace("late", "later"), "/m/static/src/p.js").unwrap();
        assert_ne!(a.facts, c.facts);
    }

    fn js_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if !matches!(path.file_name().and_then(|n| n.to_str()), Some("node_modules" | "lib" | "tests" | "i18n")) {
                    js_files(&path, out);
                }
            } else if path.extension().and_then(|e| e.to_str()) == Some("js") {
                out.push(path);
            }
        }
    }

    fn syntax_errors(text: &str) -> usize {
        use oxc::allocator::Allocator;
        let allocator = Allocator::default();
        oxc::parser::Parser::new(&allocator, text, oxc::span::SourceType::mjs()).parse().diagnostics.len()
    }

    /// Every patch file of the Odoo of `COMMUNITY_PATH`: the copy has the length (UTF-16) and the line breaks of the file,
    /// parses where the file does, and has a class for the patches that have a copy
    #[test]
    fn the_copies_of_the_patch_files_of_odoo_keep_the_shape() {
        let Ok(community) = std::env::var("COMMUNITY_PATH") else { return };
        let mut files = vec![];
        js_files(&std::path::Path::new(&community).join("addons"), &mut files);
        let (mut patches, mut copies, mut members, mut checked) = (0, 0, 0, 0);
        for path in files {
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            if !text.contains("patch(") {
                continue;
            }
            let Some((copy, file)) = class_copy(&text, &path.to_string_lossy()) else { continue };
            checked += 1;
            patches += file.patches.len();
            copies += file.exported.len();
            members += file.patches.iter().map(|p| p.members.len()).sum::<usize>();
            if file.exported.is_empty() {
                assert_eq!(copy, text);
                continue;
            }
            let at = copy.rfind("\nexport {").unwrap();
            // what the tails of the patches that are variables add at the end is not the text
            let mut body = copy[..at].to_string();
            for tail in &file.tails {
                body = body.replacen(&tail.text, "", 1);
            }
            assert_eq!(units(&body), units(&text), "{}", path.display());
            assert_eq!(lines(&body), lines(&text), "{}", path.display());
            // the copy is not a syntax error where the file is none
            if syntax_errors(&text) == 0 {
                assert_eq!(syntax_errors(&copy), 0, "{} does not parse as a copy", path.display());
            }
        }
        eprintln!("PATCH CORPUS {community}: {checked} files, {patches} literal patches, {copies} copies, {members} members");
        assert!(checked > 0);
    }
}
