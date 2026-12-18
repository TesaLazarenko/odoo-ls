//! Step 10 of the JS work (docs/work/js-impl/DESIGN-E.md, section 6): a tag in a template whose component the class does not know.
//!
//! `<Chi|` also offers the exported components of the closure that the class does not list; accepting one inserts the tag and runs
//! the command `odooLs.addComponent`, for which the server computes the edit of the JS file (the import and the entry of
//! `components`) and sends it as `workspace/applyEdit`. Any form of the file that is not understood adds nothing.

use std::collections::BTreeMap;

use lsp_types::{ApplyWorkspaceEditParams, CompletionItem, CompletionItemKind, WorkspaceEdit};
use oxc::allocator::Allocator;
use oxc::ast::ast::{ClassElement, Declaration, ExportDefaultDeclarationKind, Expression, ImportDeclarationSpecifier, ObjectExpression, ObjectPropertyKind, Program, PropertyKey, Statement};
use oxc::parser::Parser;
use oxc::span::{GetSpan, SourceType};
use serde_json::{json, Value};

use crate::core::file_mgr::FileMgr;
use crate::core::js_arch_builder::JsExportKind;
use crate::features::owl_virtual;
use crate::threads::SessionInfo;

pub const COMMAND: &str = "odooLs.addComponent";

/// At most so many components are offered at once
const MAX_ITEMS: usize = 50;

/// What the command needs: the JS file of the class, the class, and the component to add
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddComponent {
    pub host_file: String,
    pub host_class: String,
    pub name: String,
    pub specifier: String,
    pub default_export: bool,
}

/// The edits that add the component: `(start, end, text)` in bytes of `text`, in the order of the file
pub fn edits_for(text: &str, add: &AddComponent) -> Result<Vec<(usize, usize, String)>, &'static str> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, text, SourceType::mjs()).parse();
    if parsed.fatal_error || !parsed.diagnostics.is_empty() {
        return Err("the file does not parse");
    }
    let program = &parsed.program;
    if has_word(text, &add.name) {
        return Err("the name is used in the file");
    }
    let mut edits = vec![import_edit(program, text, add)?, map_edit(program, text, add)?];
    edits.sort_by_key(|edit| edit.0);
    Ok(edits)
}

fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char)
    })
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The import: the name goes into an import of the same file that lists names, else a line follows the last import
fn import_edit(program: &Program<'_>, text: &str, add: &AddComponent) -> Result<(usize, usize, String), &'static str> {
    let mut last_end = None;
    for statement in program.body.iter() {
        let Statement::ImportDeclaration(import) = statement else { continue };
        last_end = Some(import.span.end as usize);
        if import.source.value.as_str() != Some(add.specifier.as_str()) || import.import_kind.is_type() {
            continue;
        }
        let Some(specifiers) = &import.specifiers else { continue };
        if add.default_export {
            continue;
        }
        let named: Vec<_> = specifiers.iter().filter(|s| matches!(s, ImportDeclarationSpecifier::ImportSpecifier(_))).collect();
        if let Some(last) = named.last() {
            return Ok((last.span().end as usize, last.span().end as usize, format!(", {}", add.name)));
        }
    }
    let line = if add.default_export { format!("import {} from \"{}\";", add.name, add.specifier) } else { format!("import {{ {} }} from \"{}\";", add.name, add.specifier) };
    match last_end {
        Some(end) => Ok((end, end, format!("\n{line}"))),
        None => {
            let start = program.body.first().map(|statement| statement.span().start as usize).unwrap_or(text.len());
            Ok((start, start, format!("{line}\n")))
        }
    }
}

fn key_is_components(key: &PropertyKey<'_>) -> bool {
    matches!(key, PropertyKey::StaticIdentifier(ident) if ident.name == "components")
}

/// The class `name`, declared at the top of the file (exported or not)
fn find_class<'a, 'b>(program: &'b Program<'a>, name: &str) -> Option<&'b oxc::ast::ast::Class<'a>> {
    program.body.iter().find_map(|statement| {
        let class = match statement {
            Statement::ClassDeclaration(class) => Some(&**class),
            Statement::ExportDeclaration(export) => match &export.declaration {
                Declaration::ClassDeclaration(class) => Some(&**class),
                _ => None,
            },
            Statement::ExportDefaultDeclaration(export) => match &export.declaration {
                ExportDefaultDeclarationKind::ClassDeclaration(class) => Some(&**class),
                _ => None,
            },
            _ => None,
        }?;
        (class.id.as_ref().map(|id| id.name.as_str()) == Some(name)).then_some(class)
    })
}

/// The entry in the map `components` of the class: an object literal of the class or the one that `X.components = {...}` assigns
fn map_edit(program: &Program<'_>, text: &str, add: &AddComponent) -> Result<(usize, usize, String), &'static str> {
    let class = find_class(program, &add.host_class).ok_or("the class is not found")?;
    let mut in_class: Option<&Expression<'_>> = None;
    let mut found_in_class = false;
    let mut template_end: Option<usize> = None;
    for element in class.body.body.iter() {
        let ClassElement::PropertyDefinition(property) = element else { continue };
        if !property.r#static {
            continue;
        }
        if key_is_components(&property.key) {
            if found_in_class {
                return Err("two maps");
            }
            found_in_class = true;
            in_class = property.value.as_ref();
        } else if matches!(&property.key, PropertyKey::StaticIdentifier(ident) if ident.name == "template") {
            template_end = Some(property.span.end as usize);
        }
    }
    // `X.components = {...}` after the class
    let mut assigned: Vec<&Expression<'_>> = vec![];
    for statement in program.body.iter() {
        let Statement::ExpressionStatement(statement) = statement else { continue };
        let Expression::AssignmentExpression(assignment) = &statement.expression else { continue };
        let oxc::ast::ast::AssignmentTarget::StaticMemberExpression(member) = &assignment.left else { continue };
        if member.property.name == "components" && matches!(&member.object, Expression::Identifier(object) if object.name.as_str() == add.host_class) {
            assigned.push(&assignment.right);
        }
    }
    let target = match (found_in_class, assigned.len()) {
        (true, 0) => Some(in_class.ok_or("the map has no value")?),
        (false, 1) => Some(assigned[0]),
        (false, 0) => None,
        _ => return Err("more than one map"),
    };
    match target {
        Some(Expression::ObjectExpression(object)) => insert_in_object(object, text, &add.name),
        Some(_) => Err("the map is no object literal"),
        None => {
            let (at, indent) = match template_end {
                Some(end) => {
                    let line_end = text[end..].find('\n').map(|n| end + n + 1).ok_or("the template is on the last line")?;
                    let line_start = text[..end].rfind('\n').map(|n| n + 1).unwrap_or(0);
                    let indent: String = text[line_start..].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
                    (line_end, indent)
                }
                None => return Err("the class has no template to follow"),
            };
            Ok((at, at, format!("{indent}static components = {{ {} }};\n", add.name)))
        }
    }
}

fn insert_in_object(object: &ObjectExpression<'_>, text: &str, name: &str) -> Result<(usize, usize, String), &'static str> {
    let (start, end) = (object.span.start as usize, object.span.end as usize);
    let Some(last) = object.properties.last() else {
        return Ok((start + 1, end - 1, format!(" {name} ")));
    };
    let last_end = match last {
        ObjectPropertyKind::ObjectProperty(property) => property.span.end as usize,
        ObjectPropertyKind::SpreadProperty(spread) => spread.span.end as usize,
    };
    let first_start = match &object.properties[0] {
        ObjectPropertyKind::ObjectProperty(property) => property.span.start as usize,
        ObjectPropertyKind::SpreadProperty(spread) => spread.span.start as usize,
    };
    let multiline = text[start..first_start].contains('\n');
    let trailing_comma = text[last_end..end].trim_start().starts_with(',');
    if multiline {
        let line_start = text[..first_start].rfind('\n').map(|n| n + 1).unwrap_or(0);
        let indent: String = text[line_start..].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        if trailing_comma {
            let comma = last_end + text[last_end..end].find(',').unwrap_or(0) + 1;
            Ok((comma, comma, format!("\n{indent}{name},")))
        } else {
            Ok((last_end, last_end, format!(",\n{indent}{name}")))
        }
    } else if trailing_comma {
        let comma = last_end + text[last_end..end].find(',').unwrap_or(0) + 1;
        Ok((comma, comma, format!(" {name},")))
    } else {
        Ok((last_end, last_end, format!(", {name}")))
    }
}

// ——————————————————————————————————————————————————— the items ———————————————————————————————————————————————————

/// The items of the components to add, for a tag name typed in the template `template`; nothing where the edit cannot be made
pub fn items(session: &mut SessionInfo, template: &str, known: &[String], typed: &str, range: lsp_types::Range) -> Vec<CompletionItem> {
    if !client_applies_edits(session) {
        return vec![];
    }
    let Some(host) = session.sync_odoo.component_mgr.component_for_template(session, template) else { return vec![] };
    let (host_file, host_class) = (host.file_path.clone(), host.class_name.clone());
    let Some(host_text) = owl_virtual::read_real_js(session, &host_file) else { return vec![] };
    let Some(scope) = crate::core::js_module_scope::importable_module_prefixes(session, &host_file) else { return vec![] };
    let typed = typed.to_lowercase();
    // the components of the module of the class first, then those of the modules it depends on: the list is cut at the limit
    let own_module = scope.first().cloned().unwrap_or_default();
    let mut names: BTreeMap<(bool, String), AddComponent> = BTreeMap::new();
    for component in session.sync_odoo.component_mgr.components() {
        if component.export_kind == JsExportKind::None || component.file_path == host_file {
            continue;
        }
        // a class that does not extend Owl's Component (directly or through a base that does) is none
        if !extends_component(session, component) {
            continue;
        }
        if known.contains(&component.class_name) || !component.file_path.ends_with(".js") || !component.file_path.contains("/static/src/") {
            continue;
        }
        if !scope.iter().any(|prefix| component.file_path.starts_with(prefix.as_str())) {
            continue;
        }
        if !typed.is_empty() && !component.class_name.to_lowercase().contains(&typed) {
            continue;
        }
        let add = AddComponent {
            host_file: host_file.clone(),
            host_class: host_class.clone(),
            name: component.class_name.clone(),
            specifier: crate::core::js_declarations::module_spec(&component.file_path),
            default_export: component.export_kind == JsExportKind::Default,
        };
        names.entry((!component.file_path.starts_with(own_module.as_str()), component.class_name.clone())).or_insert(add);
    }
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let candidates: Vec<AddComponent> = names.into_values().filter(|add| seen.insert(add.name.clone()) && edits_for(&host_text, add).is_ok()).collect();
    candidates
        .into_iter()
        .take(MAX_ITEMS)
        .map(|add| CompletionItem {
            label: add.name.clone(),
            kind: Some(CompletionItemKind::CLASS),
            detail: Some(format!("adds the import of {} and the entry in components", add.specifier)),
            // after everything that TypeScript offers
            sort_text: Some(format!("~{}", add.name)),
            filter_text: Some(add.name.clone()),
            text_edit: Some(lsp_types::CompletionTextEdit::Edit(lsp_types::TextEdit { range, new_text: add.name.clone() })),
            command: Some(lsp_types::Command {
                title: "Add the component to the class".to_string(),
                command: COMMAND.to_string(),
                arguments: Some(vec![json!({
                    "file": add.host_file,
                    "class": add.host_class,
                    "name": add.name,
                    "specifier": add.specifier,
                    "default": add.default_export,
                })]),
            }),
            ..Default::default()
        })
        .collect()
}

/// Whether the list was cut at [`MAX_ITEMS`]: the client asks again as the name grows
pub fn max_items() -> usize {
    MAX_ITEMS
}

/// Whether the class extends `Component` of Owl, directly or through bases of the project that do
fn extends_component(session: &SessionInfo, start: &crate::core::js_arch_builder::ComponentDescriptor) -> bool {
    use crate::core::js_arch_builder::{JsImportKind, SuperClassRef};
    let mut current = start;
    for _ in 0..16 {
        if let Some(SuperClassRef::Imported(source)) = &current.super_class
            && source.specifier == "@odoo/owl"
            && source.kind == JsImportKind::Named("Component".to_string())
        {
            return true;
        }
        match session.sync_odoo.component_mgr.get_super(session, current) {
            Some(next) => current = next,
            None => return false,
        }
    }
    false
}

fn client_applies_edits(session: &SessionInfo) -> bool {
    session.sync_odoo.capabilities.workspace.as_ref().and_then(|workspace| workspace.apply_edit) == Some(true)
}

// ——————————————————————————————————————————————————— the command ———————————————————————————————————————————————————

/// `workspace/executeCommand`: `None` for another command. The edit is computed from the text of the file as it is now, and sent
/// with `workspace/applyEdit`; anything unclear sends nothing and tells the user why.
pub fn execute(session: &mut SessionInfo, command: &str, arguments: &[Value]) -> Option<Result<(), String>> {
    if command != COMMAND {
        return None;
    }
    Some(run(session, arguments))
}

fn run(session: &mut SessionInfo, arguments: &[Value]) -> Result<(), String> {
    let argument = arguments.first().ok_or("the command has no argument")?;
    let text_of = |key: &str| argument.get(key).and_then(Value::as_str).map(str::to_string).ok_or_else(|| format!("the argument `{key}` is missing"));
    let add = AddComponent {
        host_file: text_of("file")?,
        host_class: text_of("class")?,
        name: text_of("name")?,
        specifier: text_of("specifier")?,
        default_export: argument.get("default").and_then(Value::as_bool).unwrap_or(false),
    };
    // what is edited is a file of the workspace, and the names are what a JS file can hold
    if !add.host_file.ends_with(".js") || !session.file_mgr().is_in_workspace(&add.host_file) {
        return Err("the file is not a JavaScript file of the workspace".to_string());
    }
    let is_name = |name: &str| !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(is_word_char);
    if !is_name(&add.name) || !is_name(&add.host_class) || add.specifier.contains(['"', '\\', '\n']) {
        return Err("the name of the component is not an identifier".to_string());
    }
    if !client_applies_edits(session) {
        return Err("the client does not apply edits of the server".to_string());
    }
    let text = owl_virtual::read_real_js(session, &add.host_file).ok_or("the file cannot be read")?;
    let edits = edits_for(&text, &add).map_err(|why| format!("The component is not added: {why}"))?;
    let encoding = session.sync_odoo.encoding;
    let text_edits: Vec<lsp_types::TextEdit> = edits
        .into_iter()
        .map(|(start, end, new_text)| lsp_types::TextEdit { range: owl_virtual::byte_range_to_lsp_range(&text, start..end, encoding), new_text })
        .collect();
    let uri = FileMgr::try_pathname2uri(&add.host_file)?;
    let mut changes = std::collections::HashMap::new();
    changes.insert(uri, text_edits);
    let edit = WorkspaceEdit { changes: Some(changes), ..Default::default() };
    let params = ApplyWorkspaceEditParams { label: Some("Add the component".to_string()), edit };
    // the command is answered at once; the client's answer to the edit is read when it comes (a refusal is shown to the user)
    session.send_request_no_wait("workspace/applyEdit", params).map_err(|error| format!("the edit cannot be sent: {error:?}"))?;
    Ok(())
}

#[cfg(test)]
mod unit {
    use super::*;

    fn add() -> AddComponent {
        AddComponent { host_file: "/m/static/src/h.js".into(), host_class: "Host".into(), name: "Child".into(), specifier: "@m/child".into(), default_export: false }
    }

    fn apply(text: &str, add: &AddComponent) -> Result<String, &'static str> {
        let mut out = text.to_string();
        for (start, end, new) in edits_for(text, add)?.into_iter().rev() {
            out.replace_range(start..end, &new);
        }
        Ok(out)
    }

    #[test]
    fn a_map_of_one_entry_and_an_empty_one() {
        let head = "import { Component } from \"@odoo/owl\";\nimport { A } from \"./a\";\n\nexport class Host extends Component {\n    static template = \"m.Host\";\n";
        let got = apply(&format!("{head}    static components = {{ A }};\n}}\n"), &add()).unwrap();
        assert!(got.contains("import { A } from \"./a\";\nimport { Child } from \"@m/child\";"), "{got}");
        assert!(got.contains("static components = { A, Child };"), "{got}");
        let got = apply(&format!("{head}    static components = {{}};\n}}\n"), &add()).unwrap();
        assert!(got.contains("static components = { Child };"), "{got}");
    }

    #[test]
    fn a_multiline_map_keeps_its_layout() {
        let text = "import { A } from \"./a\";\nexport class Host {\n    static template = \"m.Host\";\n    static components = {\n        A,\n        B,\n    };\n}\n";
        let got = apply(text, &add()).unwrap();
        assert!(got.contains("        B,\n        Child,\n    };"), "{got}");
    }

    #[test]
    fn no_map_adds_the_field_after_the_template_and_a_variable_adds_nothing() {
        let text = "import { A } from \"./a\";\nexport class Host {\n    static template = \"m.Host\";\n}\n";
        let got = apply(text, &add()).unwrap();
        assert!(got.contains("    static template = \"m.Host\";\n    static components = { Child };\n}"), "{got}");
        let text = "import { A } from \"./a\";\nexport class Host {\n    static template = \"m.Host\";\n    static components = shared;\n}\n";
        assert!(edits_for(text, &add()).is_err());
        let text = "import { A } from \"./a\";\nconst Child = 5;\nexport class Host {\n    static template = \"m.Host\";\n}\n";
        assert!(edits_for(text, &add()).is_err());
    }

    #[test]
    fn the_import_of_the_same_file_gets_the_name() {
        let text = "import { Other } from \"@m/child\";\nexport class Host {\n    static template = \"m.Host\";\n    static components = { Other };\n}\n";
        let got = apply(text, &add()).unwrap();
        assert!(got.contains("import { Other, Child } from \"@m/child\";") && got.matches("import").count() == 1, "{got}");
    }

    #[test]
    fn x_components_after_the_class() {
        let text = "import { A } from \"./a\";\nexport class Host {\n    static template = \"m.Host\";\n}\nHost.components = { A };\n";
        let got = apply(text, &add()).unwrap();
        assert!(got.contains("Host.components = { A, Child };"), "{got}");
    }
}
