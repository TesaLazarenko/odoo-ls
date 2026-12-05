//! `textDocument/prepareRename` and `textDocument/rename`: a symbol of the workspace (function,
//! class, variable, field, model name) renamed with all its references, in Python, XML and CSV.

use std::collections::{HashMap, HashSet};

use lsp_types::{
    Location, PrepareRenameResponse, Range, RenameParams, TextDocumentPositionParams, TextEdit, Uri, WorkspaceEdit,
};

use crate::constants::{OYarn, SymType};
use crate::core::entry_point::EntryPointType;
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr};
use crate::core::file_mgr::{
    FileInfoKey, FileMgr, offset_to_position_with_line_index, position_to_offset_with_line_index,
};
use crate::core::odoo::SyncOdoo;
use crate::core::symbols::ModuleSymbol;
use crate::core::symbols::storage::SymbolTable;
use crate::core::symbols::storage::function_symbol::ArgumentType;
use crate::core::symbols::symbol_keys::{ClassKey, ModuleKey, SourceFileKey, SymbolKey, VariableKey};
use crate::features::ast_utils::AstUtils;
use crate::features::goto_utils::GotoSourceType;
use crate::features::hierarchy::HierarchyFeature;
use crate::features::lsp_requests::opened_file;
use crate::features::python_scopes::{NameKind, PythonScopes, ScopeKind};
use crate::features::references::ReferenceFeature;
use crate::features::xml_ast_utils::XmlAstUtils;
use crate::oyarn;
use crate::threads::SessionInfo;
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Expr, Pattern, Stmt};
use ruff_source_file::{LineIndex, PositionEncoding};
use ruff_text_size::{Ranged, TextRange, TextSize};

pub struct RenameFeature;

/// What is renamed: the name as it is spelled, and whether it is a model name (dots allowed).
struct Target {
    name: String,
    range: Range,
    /// The name at the position asked for, when it is a keyword argument.
    keyword: Option<Range>,
    model: bool,
    /// A class: the names of its models, which are not its name (`class note`, `_name = 'note.note'`).
    class_models: Option<Vec<String>>,
    /// A name of a function: the scope that binds it.
    local: Option<usize>,
    xml_id: bool,
    /// The name an import gives (`as name`): none of the symbols has it.
    alias: bool,
    /// Where what is renamed is: the position asked for, or the parameter that a keyword argument names.
    position: TextDocumentPositionParams,
    /// A name of the file, in a function that binds it (`global`): where the file does.
    declared_at: Option<lsp_types::Position>,
}

/// A name that a call (`f(name=1)`) or a class pattern (`case A(name=1)`) gives to what `callee` is.
struct KeywordName {
    callee: Expr,
    /// the first argument of the call
    first: Option<Expr>,
    range: TextRange,
    pattern: bool,
    /// of a class statement (`class A(Base, name=1)`): given to `__init_subclass__` of the base `callee`
    class: bool,
}

/// Where a keyword name is looked for.
#[derive(Clone, Copy)]
struct KeywordKinds {
    calls: bool,
    patterns: bool,
}

/// The keyword names `name` of a file.
struct KeywordNames<'n> {
    name: &'n str,
    kinds: KeywordKinds,
    found: Vec<KeywordName>,
}

impl<'a> Visitor<'a> for KeywordNames<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if let Stmt::ClassDef(def) = stmt
            && self.kinds.calls
            && let Some(arguments) = def.arguments.as_ref()
        {
            for arg in arguments
                .keywords
                .iter()
                .filter_map(|keyword| keyword.arg.as_ref())
                .filter(|arg| arg.id == self.name)
            {
                for base in arguments.args.iter() {
                    self.found.push(KeywordName {
                        callee: base.clone(),
                        first: None,
                        range: arg.range(),
                        pattern: false,
                        class: true,
                    });
                }
            }
        }
        visitor::walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Call(call) = expr
            && self.kinds.calls
        {
            for arg in call
                .arguments
                .keywords
                .iter()
                .filter_map(|keyword| keyword.arg.as_ref())
                .filter(|arg| arg.id == self.name)
            {
                self.found.push(KeywordName {
                    callee: call.func.as_ref().clone(),
                    first: call.arguments.args.first().cloned(),
                    range: arg.range(),
                    pattern: false,
                    class: false,
                });
            }
        }
        visitor::walk_expr(self, expr);
    }

    fn visit_pattern(&mut self, pattern: &'a Pattern) {
        if let Pattern::MatchClass(class) = pattern
            && self.kinds.patterns
        {
            for keyword in class
                .arguments
                .keywords
                .iter()
                .filter(|keyword| keyword.attr.id == self.name)
            {
                self.found.push(KeywordName {
                    callee: class.cls.as_ref().clone(),
                    first: None,
                    range: keyword.attr.range(),
                    pattern: true,
                    class: false,
                });
            }
        }
        visitor::walk_pattern(self, pattern);
    }
}

/// A file a rename edits.
struct EditedFile {
    text: String,
    index: LineIndex,
    scopes: PythonScopes,
    /// the scopes whose name is the renamed one
    roots: HashSet<usize>,
    /// the imports (`from m import name`) of what is renamed
    imports: HashSet<TextSize>,
}

impl EditedFile {
    fn of(text: String) -> Self {
        let index = LineIndex::from_source_text(&text);
        let scopes = PythonScopes::of_text(&text);
        Self {
            text,
            index,
            scopes,
            roots: HashSet::new(),
            imports: HashSet::new(),
        }
    }

    fn offset(&self, position: lsp_types::Position, encoding: PositionEncoding) -> TextSize {
        TextSize::new(position_to_offset_with_line_index(
            &self.index,
            &self.text,
            position.line,
            position.character,
            encoding,
        ) as u32)
    }

    fn range(&self, range: TextRange, encoding: PositionEncoding) -> Range {
        Range {
            start: offset_to_position_with_line_index(&self.index, &self.text, range.start().to_usize(), encoding),
            end: offset_to_position_with_line_index(&self.index, &self.text, range.end().to_usize(), encoding),
        }
    }
}

/// The edits of a rename, per file.
#[derive(Default)]
struct Edits {
    changes: HashMap<Uri, Vec<TextEdit>>,
    /// an edit cannot be made: nothing is renamed
    refused: bool,
}

impl Edits {
    fn add(&mut self, uri: &Uri, range: Range, new_text: String) {
        let edits = self.changes.entry(uri.clone()).or_default();
        if !edits.iter().any(|edit| edit.range == range) {
            edits.push(TextEdit { range, new_text });
        }
    }
}

impl RenameFeature {
    pub fn prepare(session: &mut SessionInfo, params: TextDocumentPositionParams) -> Option<PrepareRenameResponse> {
        let target = Self::target(session, &params)?;
        Some(PrepareRenameResponse::RangeWithPlaceholder {
            range: target.keyword.unwrap_or(target.range),
            placeholder: target.name,
        })
    }

    pub fn rename(session: &mut SessionInfo, params: RenameParams) -> Option<WorkspaceEdit> {
        let target = Self::target(session, &params.text_document_position)?;
        let position = &target.position;
        let valid = if target.model {
            !params.new_name.is_empty() && params.new_name.split('.').all(Self::is_identifier)
        } else {
            let name = if target.xml_id {
                params.new_name.replace('-', "_")
            } else {
                params.new_name.clone()
            };
            Self::is_identifier(&name) && (target.xml_id || !Self::is_keyword(&params.new_name))
        };
        if !valid {
            return None;
        }
        if let Some(scope) = target.local {
            return Self::rename_local(session, &target, scope, &params.new_name);
        }
        let encoding = session.sync_odoo.encoding;
        let file = opened_file(session, &position.text_document.uri)?;
        let file_symbol = file.symbol_or_loader(session)?;
        let (mut locations, mut declarations) = ReferenceFeature::get_references_of_members(
            session,
            file_symbol,
            file.info,
            position.position.line,
            position.position.character,
            &Self::is_editable,
        )?;
        // what a function binds with `global` is that of the file
        if let Some(declared) = target.declared_at {
            let (others, other_declarations) = ReferenceFeature::get_references_of_members(
                session,
                file_symbol,
                file.info,
                declared.line,
                declared.character,
                &Self::is_editable,
            )?;
            locations.extend(others);
            declarations.extend(other_declarations);
        }
        // the type parameters of a `type` statement are names of the statement only, not of the scope that holds them
        let is_type_param = |session: &SessionInfo, declaration: &SymbolKey| matches!(declaration, SymbolKey::Variable(variable) if session.st()[*variable].is_type_param);
        if declarations
            .iter()
            .any(|declaration| !is_type_param(session, declaration))
        {
            declarations.retain(|declaration| !is_type_param(session, declaration));
        }
        // the declarations: their name only, not another word of their body
        let mut names: Vec<Location> = vec![];
        let mut wholes: Vec<Location> = vec![];
        // the attributes of classes that are no models
        let mut members: Vec<(ClassKey, SymbolKey)> = vec![];
        let mut fields: HashSet<SymbolKey> = HashSet::new();
        for declaration in declarations {
            if !matches!(
                declaration,
                SymbolKey::Function(_) | SymbolKey::Class(_) | SymbolKey::Variable(_)
            ) {
                continue;
            }
            if SymbolTable::is_field(session, declaration) {
                fields.insert(declaration);
            }
            if let Some(class) = Self::class_of_attribute(session, declaration)
                && session.st()[class]._model.is_none()
                && !members.iter().any(|(other, _)| *other == class)
            {
                members.push((class, declaration));
            }
            if let Some((uri, whole, name)) = HierarchyFeature::location(session, declaration) {
                wholes.push(Location {
                    uri: uri.clone(),
                    range: whole,
                });
                if !target.model {
                    names.push(Location { uri, range: name });
                }
            }
        }
        let references: HashSet<(Uri, u32, u32)> = locations
            .iter()
            .map(|location| {
                (
                    location.uri.clone(),
                    location.range.start.line,
                    location.range.start.character,
                )
            })
            .collect();
        // a string spelled as the model, that is not its name
        if target.model
            && Self::is_python_path(&FileMgr::uri2pathname(position.text_document.uri.as_str()))
            && !locations.iter().any(|location| {
                location.uri == position.text_document.uri
                    && !wholes.contains(location)
                    && location.range.start <= target.range.start
                    && target.range.end <= location.range.end
            })
        {
            return None;
        }
        let from_cursor = Location {
            uri: position.text_document.uri.clone(),
            range: target.range,
        };
        let locations: Vec<Location> = locations
            .into_iter()
            .filter(|location| target.model || !wholes.contains(location) || names.contains(location))
            .chain(names.iter().cloned())
            .chain(std::iter::once(from_cursor.clone()))
            .collect();
        // the same alias given by the imports of other files (`from m import Order as O` in each) is a name of theirs
        let locations: Vec<Location> = match target.alias {
            true => {
                let origins = Self::alias_origins_at(session, &from_cursor, &target.name);
                locations
                    .into_iter()
                    .filter(|location| {
                        *location == from_cursor || origins.is_empty() || {
                            let at = Self::alias_origins_at(session, location, &target.name);
                            at.is_empty() || !at.is_disjoint(&origins)
                        }
                    })
                    .collect()
            }
            false => locations,
        };
        // an alias imported in a class body and bound again there (`cal = staticmethod(cal)`): `self.cal` and `K.cal`
        // read the new binding of the class, renamed with it
        let mut locations = locations;
        if target.alias {
            let mut rebound = vec![];
            // by file: its symbol, and the lines that import (only an import of the class body gives it the alias)
            let mut files: HashMap<Uri, Option<(SourceFileKey, FileInfoKey, Vec<bool>)>> = HashMap::new();
            let mut classes = HashSet::new();
            for location in locations.iter() {
                let found = files.entry(location.uri.clone()).or_insert_with(|| {
                    let path = FileMgr::uri2pathname(location.uri.as_str());
                    if !Self::is_python_path(&path) {
                        return None;
                    }
                    let file = SyncOdoo::get_symbol_of_opened_file(session, std::path::Path::new(&path))?;
                    let info = session.file_mgr().get_file_info(&path)?;
                    let imports = session.file_mgr()[info]
                        .text_document()?
                        .contents()
                        .lines()
                        .map(|line| line.contains("import"))
                        .collect();
                    Some((file, info, imports))
                });
                let Some((file, info, imports)) = found.as_ref() else {
                    continue;
                };
                let (file, info) = (*file, *info);
                if !imports
                    .get(location.range.start.line as usize)
                    .copied()
                    .unwrap_or(false)
                {
                    continue;
                }
                let offset = session.file_mgr()[info].position_to_offset(
                    location.range.start.line,
                    location.range.start.character,
                    encoding,
                ) as u32;
                let SymbolKey::Class(class) = session.st().get_scope_symbol(file, offset, false) else {
                    continue;
                };
                if !classes.insert(class) {
                    continue;
                }
                let st = session.st();
                let variables: Vec<VariableKey> = st
                    .iter_symbols(class.into())
                    .find(|(name, _)| name.as_str() == target.name)
                    .map(|(_, sections)| {
                        sections
                            .values()
                            .flatten()
                            .filter_map(|symbol| match symbol {
                                SymbolKey::Variable(variable) if !st[*variable].is_import_variable => Some(*variable),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for variable in variables {
                    let at = session.file_mgr()[info]
                        .offset_to_position(session.st()[variable].range.start().to_u32(), encoding);
                    rebound.push((file, info, at));
                }
            }
            for (file, info, at) in rebound {
                if let Some((found, _)) = ReferenceFeature::get_references_of_members(
                    session,
                    file,
                    info,
                    at.line,
                    at.character,
                    &Self::is_editable,
                ) {
                    locations.extend(
                        found
                            .into_iter()
                            .filter(|location| !locations.contains(location))
                            .collect::<Vec<_>>(),
                    );
                }
            }
        }
        let mut edits = Edits::default();
        let mut python: HashMap<Uri, EditedFile> = HashMap::new();
        if !target.model {
            for location in locations.iter() {
                let path = FileMgr::uri2pathname(location.uri.as_str());
                if !python.contains_key(&location.uri)
                    && Self::is_python_path(&path)
                    && let Some(text) = Self::text_of(session, &path)
                {
                    python.insert(location.uri.clone(), EditedFile::of(text));
                }
            }
            // the scopes that declare or import it, and that of the name under the cursor
            for location in locations.iter() {
                let Some(file) = python.get_mut(&location.uri) else {
                    continue;
                };
                let start = file.offset(location.range.start, encoding);
                let Some(occurrence) = file.scopes.at(start) else {
                    continue;
                };
                if occurrence.name != target.name {
                    continue;
                }
                // a function or a class of a branch that is not read: what has its name elsewhere is another one
                let before = file.text[..start.to_usize()].trim_end();
                if *location == from_cursor
                    && occurrence.binds
                    && (before.ends_with("def") || before.ends_with("class"))
                    && !names.contains(location)
                {
                    return None;
                }
                let import = occurrence.kind.is_unaliased_import();
                let referenced = references.contains(&(
                    location.uri.clone(),
                    location.range.start.line,
                    location.range.start.character,
                ));
                let root = file.scopes.binding(occurrence).filter(|&scope| {
                    import && referenced
                        || *location == from_cursor && !file.scopes.is_read_in_class(occurrence)
                        || names.contains(location)
                        || referenced && file.scopes.may_be_star_imported(scope, &target.name)
                });
                if import && referenced {
                    file.imports.insert(start);
                }
                file.roots.extend(root);
            }
            // the imports that give it the name
            if target.alias {
                for location in locations.iter() {
                    let Some(file) = python.get_mut(&location.uri) else {
                        continue;
                    };
                    let range = TextRange::new(
                        file.offset(location.range.start, encoding),
                        file.offset(location.range.end, encoding),
                    );
                    let roots: Vec<usize> = file
                        .scopes
                        .aliases(&target.name)
                        .filter(|(alias, _)| range.contains_range(*alias))
                        .map(|(_, scope)| scope)
                        .collect();
                    file.roots.extend(roots);
                }
            }
        }
        // the arguments and the patterns that name an attribute of a class
        for (class, declaration) in members {
            let classes: HashSet<SymbolKey> = std::iter::once(class)
                .chain(HierarchyFeature::inheriting_member(session, class, &target.name))
                .map(SymbolKey::from)
                .collect();
            let kinds = KeywordKinds {
                calls: Self::is_constructor_parameter(session, class, declaration),
                patterns: true,
            };
            for (uri, range) in Self::keyword_names(session, &classes, &target.name, kinds) {
                if Self::is_editable_file(session, &uri, &position.text_document.uri) {
                    edits.add(&uri, range, params.new_name.clone());
                } else {
                    edits.refused = true;
                }
            }
        }
        for location in locations.iter() {
            match python.get(&location.uri) {
                Some(file) => Self::edit_python(
                    session,
                    &mut edits,
                    &target,
                    file,
                    location,
                    &position.text_document.uri,
                    &params.new_name,
                ),
                None => Self::edit_at(
                    session,
                    &mut edits,
                    &target,
                    location,
                    &target.name,
                    &params.new_name,
                    target.model,
                    &position.text_document.uri,
                ),
            }
        }
        for (uri, file) in python.iter() {
            Self::edit_scopes(
                session,
                &mut edits,
                &target,
                uri,
                file,
                &position.text_document.uri,
                &params.new_name,
            );
        }
        // the XML id `model_<name>` Odoo gives the `ir.model` record of a model, in each module
        // declaring or extending it (`ref="model_x"`, `model_id:id` of a CSV, `env.ref`)
        if target.model {
            let old_id = format!("model_{}", target.name.replace('.', "_"));
            let new_id = format!("model_{}", params.new_name.replace('.', "_"));
            for location in Self::model_xml_id_references(session, &target.name, &old_id) {
                Self::edit_at(
                    session,
                    &mut edits,
                    &target,
                    &location,
                    &old_id,
                    &new_id,
                    false,
                    &position.text_document.uri,
                );
            }
        }
        // and those of its fields (`field_<model>__<field>`, `selection__<model>__<field>__<value>`)
        for (models, old_id, new_id) in Self::generated_ids(session, &target, &fields, &params.new_name) {
            for module in Self::modules_of(session, &models) {
                for location in ReferenceFeature::xml_id_references(session, module, &old_id) {
                    Self::edit_at(
                        session,
                        &mut edits,
                        &target,
                        &location,
                        &old_id,
                        &new_id,
                        false,
                        &position.text_document.uri,
                    );
                }
            }
        }
        if edits.refused {
            return None;
        }
        // of a search that was not finished
        if session.sync_odoo.is_request_cancelled() {
            return None;
        }
        Some(WorkspaceEdit {
            changes: Some(edits.changes),
            document_changes: None,
            change_annotations: None,
        })
    }

    /// The rename of a name of a function, and, when it is a parameter, of the same parameter of the overrides and of the
    /// arguments of the calls that name it.
    fn rename_local(session: &mut SessionInfo, target: &Target, scope: usize, new_name: &str) -> Option<WorkspaceEdit> {
        let encoding = session.sync_odoo.encoding;
        let uri = &target.position.text_document.uri;
        let file = opened_file(session, uri)?;
        let text = session.file_mgr()[file.info].text_document()?.contents().to_string();
        let mut files = HashMap::from([(uri.clone(), EditedFile::of(text))]);
        let mut scopes = vec![(uri.clone(), scope)];
        let mut callees: HashSet<SymbolKey> = HashSet::new();
        // an override that is not of the workspace keeps the name
        let mut foreign = false;
        let edited = &files[uri];
        let parameter = edited
            .scopes
            .bound_to(scope, &target.name)
            .find(|occurrence| occurrence.kind == NameKind::Parameter { keyword: true })
            .map(|parameter| parameter.range);
        if let Some(owner) = edited.scopes.owner(scope)
            && let Some(parameter) = parameter
        {
            let is_constructor = matches!(
                &edited.text[owner.start().to_usize()..owner.end().to_usize()],
                "__init__" | "__new__"
            );
            let class = edited
                .scopes
                .class_of_method(scope)
                .and_then(|class| edited.scopes.owner(class));
            let owner = edited.range(owner, encoding);
            let class = class.map(|class| edited.range(class, encoding));
            let is_first = edited.scopes.first_parameter(scope) == Some(parameter);
            let file_symbol = file.symbol?;
            // what is declared there: of a branch that is not read, another symbol of the name is not it
            let symbols_at = |session: &mut SessionInfo, range: Range| {
                let found: Vec<SymbolKey> = ReferenceFeature::definition_sources(
                    session,
                    file_symbol,
                    file.info,
                    range.start.line,
                    range.start.character,
                )
                .unwrap_or_default()
                .into_iter()
                .filter_map(|definition| match definition.source {
                    GotoSourceType::SymbolKey(symbol) => Some(symbol),
                    _ => None,
                })
                .collect();
                found
                    .into_iter()
                    .filter(|&symbol| {
                        HierarchyFeature::location(session, symbol)
                            .is_some_and(|(at, _, name)| at == *uri && name == range)
                    })
                    .collect::<Vec<SymbolKey>>()
            };
            for function in symbols_at(session, owner) {
                // the record or the class: no call names it
                if class.is_some()
                    && is_first
                    && matches!(function, SymbolKey::Function(function) if !session.st()[function].is_static)
                {
                    continue;
                }
                let members = match class {
                    Some(_) if !is_constructor => HierarchyFeature::same_member(session, function),
                    _ => vec![function],
                };
                callees.insert(function);
                callees.extend(
                    members
                        .into_iter()
                        .chain(HierarchyFeature::overloads(session, function))
                        .filter(|&member| Self::parameter(session, member, &target.name).is_some()),
                );
            }
            for &callee in callees.iter() {
                if !Self::is_editable(session, callee) {
                    foreign = true;
                    continue;
                }
                // the same parameter of the other signatures
                let Some((uri, _, name)) = HierarchyFeature::location(session, callee) else {
                    continue;
                };
                if !files.contains_key(&uri) {
                    let Some(text) = Self::text_of(session, &FileMgr::uri2pathname(uri.as_str())) else {
                        continue;
                    };
                    files.insert(uri.clone(), EditedFile::of(text));
                }
                let file = &files[&uri];
                let name = TextRange::new(file.offset(name.start, encoding), file.offset(name.end, encoding));
                if let Some(scope) = file.scopes.body_of(name)
                    && !scopes.contains(&(uri.clone(), scope))
                {
                    scopes.push((uri, scope));
                }
            }
            if is_constructor && let Some(class) = class {
                for class in symbols_at(session, class) {
                    callees.insert(class);
                    if let SymbolKey::Class(class) = class {
                        callees.extend(
                            HierarchyFeature::inheriting_member(session, class, "__init__")
                                .into_iter()
                                .map(SymbolKey::from),
                        );
                    }
                }
            }
        }
        let mut edits = Edits::default();
        for (uri, scope) in scopes {
            if foreign && uri != target.position.text_document.uri {
                continue;
            }
            let file = &files[&uri];
            for occurrence in file.scopes.bound_to(scope, &target.name) {
                let range = file.range(occurrence.range, encoding);
                match occurrence.kind {
                    NameKind::ImportFrom | NameKind::Import => {
                        edits.add(&uri, range, format!("{} as {}", target.name, new_name))
                    }
                    NameKind::ImportDotted => return None,
                    _ => edits.add(&uri, range, new_name.to_string()),
                }
            }
        }
        let names = Self::keyword_names(
            session,
            &callees,
            &target.name,
            KeywordKinds {
                calls: true,
                patterns: false,
            },
        );
        // what the calls reach is not all renamed
        if foreign && !names.is_empty() {
            return None;
        }
        for (location_uri, range) in names {
            if !Self::is_editable_file(session, &location_uri, uri) {
                return None;
            }
            edits.add(&location_uri, range, new_name.to_string());
        }
        // of a search that was not finished
        if session.sync_odoo.is_request_cancelled() {
            return None;
        }
        Some(WorkspaceEdit {
            changes: Some(edits.changes),
            document_changes: None,
            change_annotations: None,
        })
    }

    /// The file whose import gives the name `alias` that `file` has at its top level, or that the import `variable`
    /// gives: the first of the chain of imports (`from .b import X` of `from .a import X`) that does not import it again.
    fn alias_origin(
        session: &SessionInfo,
        file: SourceFileKey,
        variable: Option<VariableKey>,
        alias: &str,
    ) -> SourceFileKey {
        let st = session.st();
        let mut file = file;
        let mut variable = variable;
        for _ in 0..32 {
            let import = variable
                .take()
                .map(SymbolKey::Variable)
                .into_iter()
                .chain(st.get_content_symbol(file.into(), alias, u32::MAX).symbols)
                .find(|symbol| matches!(symbol, SymbolKey::Variable(variable) if st[*variable].is_import_variable));
            let imported = import.and_then(|import| {
                st[import.unwrap_variable_key()]
                    .evaluations
                    .iter()
                    .find_map(|evaluation| evaluation.symbol.get_symbol_ptr().upgrade_weak(st))
            });
            match imported {
                Some(SymbolKey::Variable(variable))
                    if st[variable].is_import_variable && st[variable].name == alias =>
                {
                    match st.get_file(variable.into()) {
                        Some(exporter) if exporter != file => file = exporter,
                        _ => break,
                    }
                }
                _ => break,
            }
        }
        file
    }

    /// The files whose imports give the name `alias` that `variables` (the bindings of a name, in `file`) hold. A binding
    /// that is no import is the file's own name.
    fn alias_origins_of(
        session: &SessionInfo,
        file: SourceFileKey,
        variables: &[SymbolKey],
        alias: &str,
    ) -> HashSet<SourceFileKey> {
        let st = session.st();
        let imports: Vec<VariableKey> = variables
            .iter()
            .filter_map(|&symbol| match symbol {
                SymbolKey::Variable(variable) if st[variable].is_import_variable => Some(variable),
                _ => None,
            })
            .collect();
        match imports.is_empty() {
            true => HashSet::from([file]),
            false => imports
                .into_iter()
                .map(|import| {
                    Self::alias_origin(session, st.get_file(import.into()).unwrap_or(file), Some(import), alias)
                })
                .collect(),
        }
    }

    /// The files whose imports give the alias `name` at `location`: those of the binding the name has there (in a
    /// function, a class body, at the top level), of the import it stands in (`from .b import name as other`), or of the
    /// module or the class before it (`module.name`, `self.name`). Empty when that is not known.
    fn alias_origins_at(session: &mut SessionInfo, location: &Location, name: &str) -> HashSet<SourceFileKey> {
        let path = FileMgr::uri2pathname(location.uri.as_str());
        if !Self::is_python_path(&path) {
            return HashSet::new();
        }
        let Some(file) = SyncOdoo::get_symbol_of_opened_file(session, std::path::Path::new(&path)) else {
            return HashSet::new();
        };
        let Some(info) = session.file_mgr().get_file_info(&path) else {
            return HashSet::new();
        };
        FileMgr::ensure_ast(session, info);
        let encoding = session.sync_odoo.encoding;
        let start = TextSize::new(session.file_mgr()[info].position_to_offset(
            location.range.start.line,
            location.range.start.character,
            encoding,
        ) as u32);
        let end = TextSize::new(session.file_mgr()[info].position_to_offset(
            location.range.end.line,
            location.range.end.character,
            encoding,
        ) as u32);
        let Some(ast) = session.file_mgr()[info].file_info_ast.ast.as_py_ast().cloned() else {
            return HashSet::new();
        };
        let text = session.file_mgr()[info]
            .text_document()
            .map(|text| text.contents().to_string())
            .unwrap_or_default();
        /// What stands at the name: the value of an attribute, or the range of an alias of an import (and its name).
        enum At {
            Receiver(Expr),
            Import(TextRange, String),
        }
        /// The name `.2` at `.0..=.1`: the location may be of the whole alias (`name as other`). `.4`: the text, for the
        /// annotations written as strings (`"module.name"`).
        struct Find<'a>(TextSize, TextSize, &'a str, Option<At>, &'a str);
        impl<'a> Visitor<'a> for Find<'_> {
            fn visit_stmt(&mut self, stmt: &'a Stmt) {
                if let Stmt::ImportFrom(import) = stmt {
                    for alias in import.names.iter() {
                        let at = |identifier: &ruff_python_ast::Identifier| {
                            identifier.as_str() == self.2
                                && (identifier.range.start() == self.0 || identifier.range.end() == self.1)
                        };
                        let at_name = at(&alias.name);
                        let at_asname = alias.asname.as_ref().is_some_and(at);
                        if at_name || at_asname {
                            let bound = alias.asname.as_ref().unwrap_or(&alias.name).to_string();
                            self.3 = Some(At::Import(alias.range, bound));
                        }
                    }
                }
                visitor::walk_stmt(self, stmt);
            }
            fn visit_expr(&mut self, expr: &'a Expr) {
                if let Expr::Attribute(attribute) = expr
                    && attribute.attr.range.end() == self.1
                    && attribute.attr.as_str() == self.2
                {
                    self.3 = Some(At::Receiver(attribute.value.as_ref().clone()));
                }
                if let Expr::StringLiteral(string) = expr
                    && string.range.contains_range(TextRange::new(self.0, self.1))
                    && let [literal] = string.value.as_slice()
                    && let Ok(parsed) = ruff_python_parser::parse_string_annotation(self.4, literal)
                {
                    self.visit_expr(&parsed.into_expr());
                }
                visitor::walk_expr(self, expr);
            }
        }
        let mut find = Find(start, end, name, None, &text);
        find.visit_body(ast.get_stmts());
        match find.3 {
            Some(At::Receiver(receiver)) => {
                let mut origins = HashSet::new();
                for (symbol, _) in Self::evaluated(session, file, &receiver) {
                    match symbol {
                        // `self.name`, `Class.name`: the alias of the body of the class, or of a base that has it (as
                        // Python finds it, along the bases); all its bindings there, an import bound again
                        // (`cal = staticmethod(cal)`) included
                        SymbolKey::Class(class) => {
                            let st = session.st();
                            let mut classes = std::collections::VecDeque::from([class]);
                            let mut seen = HashSet::new();
                            while let Some(class) = classes.pop_front() {
                                if !seen.insert(class) {
                                    continue;
                                }
                                let members: Vec<SymbolKey> = st
                                    .iter_symbols(class.into())
                                    .find(|(member, _)| member.as_str() == name)
                                    .map(|(_, sections)| sections.values().flatten().copied().collect())
                                    .unwrap_or_default();
                                if !members.is_empty() {
                                    let of_class = st.get_file(class.into()).unwrap_or(file);
                                    origins.extend(Self::alias_origins_of(session, of_class, &members, name));
                                    break;
                                }
                                classes.extend(st[class].bases.iter().filter_map(|base| base.upgrade(st)));
                            }
                        }
                        _ => {
                            if let Some(module) = symbol.as_source_file_key() {
                                origins.insert(Self::alias_origin(session, module, None, name));
                            }
                        }
                    }
                }
                origins
            }
            Some(At::Import(range, bound)) => {
                let scope = session.st().get_scope_symbol(file, range.start().to_u32(), false);
                AstUtils::build_scope(session, scope);
                match session.st().get_positioned_symbol(scope, &bound, &range) {
                    Some(variable) => Self::alias_origins_of(session, file, &[variable], name),
                    None => HashSet::new(),
                }
            }
            None => {
                let scope = session.st().get_scope_symbol(file, end.to_u32(), false);
                AstUtils::build_scope(session, scope);
                let bindings = SymbolTable::infer_name(session.sync_odoo, scope, name, Some(end.to_u32())).symbols;
                Self::alias_origins_of(session, file, &bindings, name)
            }
        }
    }

    /// The parameter `name` of a function, that a call can name.
    fn parameter(session: &SessionInfo, function: SymbolKey, name: &str) -> Option<VariableKey> {
        let SymbolKey::Function(function) = function else {
            return None;
        };
        session.st()[function]
            .args
            .iter()
            .filter(|arg| matches!(arg.arg_type, ArgumentType::ARG | ArgumentType::KWORD_ONLY))
            .filter_map(|arg| arg.symbol.upgrade(session.st()))
            .find(|&parameter| session.st()[parameter].name == name)
    }

    /// The class whose objects have the attribute `declaration`: a variable or a property of it, or a name its methods
    /// assign (`self.x = …`).
    fn class_of_attribute(session: &SessionInfo, declaration: SymbolKey) -> Option<ClassKey> {
        let class = match declaration {
            SymbolKey::Variable(variable) => session
                .st()
                .ext_symbol_target(variable)
                .or_else(|| session.st().parent(declaration)),
            SymbolKey::Function(function) if session.st()[function].is_property => session.st().parent(declaration),
            _ => None,
        };
        match class {
            Some(SymbolKey::Class(class)) => Some(class),
            _ => None,
        }
    }

    /// Whether the attribute `declaration` of `class` is a parameter of the constructor of the class: a field of a
    /// dataclass or of a named tuple.
    fn is_constructor_parameter(session: &SessionInfo, class: ClassKey, declaration: SymbolKey) -> bool {
        let st = session.st();
        if st.parent(declaration) != Some(class.into()) {
            return false;
        }
        let Some(file) = st.get_file(class.into()) else {
            return false;
        };
        let Some(info) = session.file_mgr().get_file_info(st.file_path(file)) else {
            return false;
        };
        let Some(text) = session.file_mgr()[info]
            .text_document()
            .map(|document| document.contents())
        else {
            return false;
        };
        let slice = |range: TextRange| text.get(range.start().to_usize()..range.end().to_usize());
        // an annotated attribute
        let annotated = slice(TextRange::new(st.range(declaration).start(), TextSize::of(text)))
            .and_then(|rest| rest.strip_prefix(st.name(declaration).as_str()))
            .is_some_and(|rest| rest.trim_start().starts_with(':'));
        let decorators =
            slice(TextRange::new(st[class].range.start(), st[class].body_range.start())).unwrap_or_default();
        annotated
            && (decorators
                .lines()
                .any(|line| line.trim_start().starts_with('@') && line.contains("dataclass"))
                || st[class]
                    .bases
                    .iter()
                    .filter_map(|base| base.upgrade(st))
                    .any(|base| st[base].name == "NamedTuple"))
    }

    /// The functions and the classes that a call of `callee` in `file` calls. `None` when it may call another thing.
    fn callees(session: &mut SessionInfo, file: SourceFileKey, name: &KeywordName) -> Vec<SymbolKey> {
        let mut callees = Self::called(session, file, &name.callee);
        if name.class {
            let module = session.st().find_module(file);
            return callees
                .into_iter()
                .filter(|callee| matches!(callee, SymbolKey::Class(_)))
                .flat_map(|class| {
                    SymbolTable::get_member_symbol(
                        session,
                        class,
                        "__init_subclass__",
                        module,
                        true,
                        false,
                        true,
                        false,
                        false,
                    )
                    .0
                })
                .collect();
        }
        // what is called through `partial(f, name=1)`, `replace(record, name=1)`, `record._replace(name=1)`
        let through = |session: &SessionInfo, callee: &SymbolKey, tree: (&str, &[&str])| {
            session
                .sync_odoo
                .match_tree_from_any_entry(*callee, (&[tree.0], tree.1))
        };
        if let [callee] = callees.as_slice()
            && let Some(first) = name.first.as_ref()
        {
            if through(session, callee, ("functools", &["partial"])) {
                callees = Self::called(session, file, first);
            } else if through(session, callee, ("dataclasses", &["replace"]))
                || through(session, callee, ("copy", &["replace"]))
            {
                callees = Self::classes_of(session, file, first);
            }
        }
        if let Expr::Attribute(attribute) = &name.callee
            && attribute.attr.as_str() == "_replace"
            && callees.iter().all(|&callee| session.st().is_external(callee))
        {
            callees = Self::classes_of(session, file, &attribute.value);
        }
        callees
    }

    /// What the expression is: the symbols, with whether each is an instance of the class.
    fn evaluated(session: &mut SessionInfo, file: SourceFileKey, expr: &Expr) -> Vec<(SymbolKey, bool)> {
        let scope = session.st().get_scope_symbol(file, expr.start().to_u32(), false);
        AstUtils::build_scope(session, scope);
        let (evaluations, _) = Evaluation::eval_from_ast(session, expr, scope, &expr.end(), false, &mut vec![]);
        let mut found = vec![];
        for evaluation in evaluations {
            let symbol = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
            for followed in SymbolTable::follow_ref(&symbol, session, None, false, false, None, None) {
                let is_instance = matches!(&followed, EvaluationSymbolPtr::WEAK(weak) | EvaluationSymbolPtr::SELF(weak) if weak.is_instance() == Some(true));
                if let Some(symbol) = followed.upgrade_weak(session.st()) {
                    found.push((symbol, is_instance));
                }
            }
        }
        found
    }

    fn called(session: &mut SessionInfo, file: SourceFileKey, expr: &Expr) -> Vec<SymbolKey> {
        let mut callees = vec![];
        for (symbol, is_instance) in Self::evaluated(session, file, expr) {
            match symbol {
                SymbolKey::Class(_) if is_instance => {
                    let module = session.st().find_module(file);
                    callees.extend(
                        SymbolTable::get_member_symbol(
                            session, symbol, "__call__", module, true, false, true, false, false,
                        )
                        .0,
                    );
                }
                SymbolKey::Class(_) | SymbolKey::Function(_) => callees.push(symbol),
                _ => {}
            }
        }
        callees
    }

    fn classes_of(session: &mut SessionInfo, file: SourceFileKey, expr: &Expr) -> Vec<SymbolKey> {
        Self::evaluated(session, file, expr)
            .into_iter()
            .filter(|(symbol, is_instance)| *is_instance && matches!(symbol, SymbolKey::Class(_)))
            .map(|(symbol, _)| symbol)
            .collect()
    }

    /// The keyword names `name` of the calls of `callees` (and the class patterns of them), and of nothing else. In the
    /// modules that are loaded: all those of the workspace are.
    fn keyword_names(
        session: &mut SessionInfo,
        callees: &HashSet<SymbolKey>,
        name: &str,
        kinds: KeywordKinds,
    ) -> Vec<(Uri, Range)> {
        if callees.is_empty() {
            return vec![];
        }
        // a method is called by its name, an `__init__` or a `__call__` by another
        let methods: Option<HashSet<String>> = callees
            .iter()
            .map(|&callee| {
                let is_method = matches!(callee, SymbolKey::Function(_))
                    && session
                        .st()
                        .parent(callee)
                        .is_some_and(|parent| parent.typ() == SymType::CLASS);
                let method = session.st().name(callee).to_string();
                (is_method
                    && !matches!(
                        method.as_str(),
                        "__init__" | "__new__" | "__call__" | "__init_subclass__"
                    ))
                .then_some(method)
            })
            .collect();
        let mut files: HashSet<SourceFileKey> = HashSet::new();
        for &callee in callees {
            files.extend(ReferenceFeature::python_files_using(session, callee, name));
        }
        let encoding = session.sync_odoo.encoding;
        let mut found = vec![];
        for file in files {
            if session.sync_odoo.is_request_cancelled() {
                break;
            }
            let path = session.st().file_path(file).to_string();
            let Some(info) = session.file_mgr().get_file_info(&path) else {
                continue;
            };
            let spells = session.file_mgr()[info].text_document().is_some_and(|document| {
                let text = document.contents();
                text.match_indices(name)
                    .any(|(index, _)| text[index + name.len()..].trim_start().starts_with('='))
                    && methods
                        .as_ref()
                        .is_none_or(|methods| methods.iter().any(|method| text.contains(method.as_str())))
            });
            if !spells {
                continue;
            }
            FileMgr::ensure_ast(session, info);
            let Some(ast) = session.file_mgr()[info].file_info_ast.ast.as_py_ast().cloned() else {
                continue;
            };
            let mut names = KeywordNames {
                name,
                kinds,
                found: vec![],
            };
            names.visit_body(ast.get_stmts());
            for keyword in names.found {
                if let Expr::Attribute(attribute) = &keyword.callee
                    && methods
                        .as_ref()
                        .is_some_and(|methods| !methods.contains(attribute.attr.as_str()))
                {
                    continue;
                }
                // the functions that have the parameter: a base without it cannot take the argument
                let called: Vec<SymbolKey> = Self::callees(session, file, &keyword)
                    .into_iter()
                    .filter(|&callee| {
                        !matches!(callee, SymbolKey::Function(_)) || Self::parameter(session, callee, name).is_some()
                    })
                    .collect();
                // called through another function too (an override): it keeps its parameter
                if !called.is_empty() && called.iter().all(|callee| callees.contains(callee)) {
                    let place = (
                        FileMgr::pathname2uri(&path),
                        session.file_mgr()[info].text_range_to_range(keyword.range, encoding),
                    );
                    if !found.contains(&place) {
                        found.push(place);
                    }
                }
            }
        }
        found
    }

    /// The parameter, or the field of a dataclass, that the keyword argument at `range` names. `None` when no keyword
    /// argument is there, `Some(None)` when what it names is not known.
    fn named_by_keyword(
        session: &mut SessionInfo,
        file: SourceFileKey,
        info: FileInfoKey,
        name: &str,
        range: TextRange,
    ) -> Option<Option<TextDocumentPositionParams>> {
        let ast = session.file_mgr()[info].file_info_ast.ast.as_py_ast().cloned()?;
        let mut names = KeywordNames {
            name,
            kinds: KeywordKinds {
                calls: true,
                patterns: true,
            },
            found: vec![],
        };
        names.visit_body(ast.get_stmts());
        names.found.retain(|keyword| keyword.range == range);
        let pattern = names.found.first()?.pattern;
        let callees: Vec<SymbolKey> = names
            .found
            .iter()
            .flat_map(|keyword| Self::callees(session, file, keyword))
            .collect();
        for callee in callees {
            let mut parameters: Vec<SymbolKey> = Self::parameter(session, callee, name)
                .map(SymbolKey::from)
                .into_iter()
                .collect();
            if let SymbolKey::Class(_) = callee {
                let module = session.st().find_module(file);
                if !pattern {
                    for constructor in SymbolTable::get_member_symbol(
                        session, callee, "__init__", module, true, false, true, false, false,
                    )
                    .0
                    {
                        parameters.extend(Self::parameter(session, constructor, name).map(SymbolKey::from));
                    }
                }
                for field in
                    SymbolTable::get_member_symbol(session, callee, name, module, true, false, false, pattern, false).0
                {
                    // also of a base
                    if let Some(class) = Self::class_of_attribute(session, field)
                        && (pattern || Self::is_constructor_parameter(session, class, field))
                    {
                        parameters.push(field);
                    }
                }
            }
            for parameter in parameters {
                // of the workspace: its file is not opened on its own for it
                if Self::is_editable(session, parameter)
                    && let Some((uri, _, range)) = HierarchyFeature::location(session, parameter)
                {
                    return Some(Some(TextDocumentPositionParams {
                        text_document: lsp_types::TextDocumentIdentifier { uri },
                        position: range.start,
                    }));
                }
            }
        }
        Some(None)
    }

    fn is_python_path(path: &str) -> bool {
        path.ends_with(".py") || path.ends_with(".pyi") || FileMgr::is_untitled(path)
    }

    /// Replaces `name` in the reference at `location` (a data file, a string).
    #[allow(clippy::too_many_arguments)]
    fn edit_at(
        session: &SessionInfo,
        edits: &mut Edits,
        target: &Target,
        location: &Location,
        name: &str,
        new_name: &str,
        model: bool,
        from: &Uri,
    ) {
        let path = FileMgr::uri2pathname(location.uri.as_str());
        let Some(text) = Self::text_of(session, &path) else {
            return;
        };
        if !model
            && let Some(models) = &target.class_models
            && Self::names_model(&text, location.range, name, models, &path, session.sync_odoo.encoding)
        {
            return;
        }
        let Some(range) = Self::name_range(&text, location.range, name, model, session.sync_odoo.encoding) else {
            return;
        };
        // no edit of a file that is not the user's, whatever leads to it
        if !Self::is_editable_file(session, &location.uri, from) {
            edits.refused = true;
            return;
        }
        edits.add(&location.uri, range, new_name.to_string());
    }

    /// Replaces the name of `target` in the reference at `location` of a Python file: a name of one of the scopes that
    /// declare or import it, an attribute, or a string.
    fn edit_python(
        session: &SessionInfo,
        edits: &mut Edits,
        target: &Target,
        file: &EditedFile,
        location: &Location,
        from: &Uri,
        new_name: &str,
    ) {
        let encoding = session.sync_odoo.encoding;
        let range = TextRange::new(
            file.offset(location.range.start, encoding),
            file.offset(location.range.end, encoding)
                .min(TextSize::of(file.text.as_str())),
        );
        let Some(slice) = file.text.get(range.start().to_usize()..range.end().to_usize()) else {
            return;
        };
        if let Some(occurrence) = file.scopes.at(range.start())
            && occurrence.name == target.name
        {
            // those of the scopes follow all together
            // read in a class before the class binds it, or what a star import binds
            let bound = file
                .scopes
                .binding(occurrence)
                .filter(|_| !file.scopes.is_read_in_class(occurrence));
            if occurrence.kind == NameKind::ImportFrom && bound.is_some_and(|scope| file.roots.contains(&scope)) {
                return;
            }
            if bound.is_none() && occurrence.range == range {
                Self::edit_at(session, edits, target, location, &target.name, new_name, false, from);
            }
            if occurrence.range == range || bound.is_some() {
                return;
            }
        }
        let is_quote = |c: char| c == '\'' || c == '"';
        // `name as other`
        if let Some(rest) = slice.strip_prefix(target.name.as_str())
            && rest.starts_with(char::is_whitespace)
            && rest.trim_start().starts_with("as ")
        {
            let name = TextRange::at(range.start(), TextSize::of(target.name.as_str()));
            let location = Location {
                uri: location.uri.clone(),
                range: file.range(name, encoding),
            };
            Self::edit_at(session, edits, target, &location, &target.name, new_name, false, from);
        } else if slice == target.name
            || slice
                .strip_suffix(target.name.as_str())
                .is_some_and(|before| before.ends_with('.'))
            || slice.starts_with(is_quote)
            || slice.starts_with(|c: char| "bBrRuUfF".contains(c)) && slice.ends_with(is_quote)
        {
            Self::edit_at(session, edits, target, location, &target.name, new_name, false, from);
        }
    }

    /// Replaces all the occurrences of the name of `target` in the scopes of `file` that declare or import it.
    fn edit_scopes(
        session: &SessionInfo,
        edits: &mut Edits,
        target: &Target,
        uri: &Uri,
        file: &EditedFile,
        from: &Uri,
        new_name: &str,
    ) {
        if file.roots.is_empty() {
            return;
        }
        if !Self::is_editable_file(session, uri, from) {
            edits.refused = true;
            return;
        }
        let encoding = session.sync_odoo.encoding;
        for &scope in file.roots.iter() {
            for occurrence in file
                .scopes
                .bound_to(scope, &target.name)
                .filter(|occurrence| !file.scopes.is_read_in_class(occurrence))
            {
                let range = file.range(occurrence.range, encoding);
                match occurrence.kind {
                    NameKind::ImportFrom | NameKind::Import if !file.imports.contains(&occurrence.range.start()) => {
                        edits.add(uri, range, format!("{} as {}", target.name, new_name))
                    }
                    NameKind::ImportDotted => edits.refused = true,
                    _ => edits.add(uri, range, new_name.to_string()),
                }
            }
        }
    }

    /// The uses of the XML id `xml_id` (`model_<name>`) of the model `model_name` in each module
    /// that has a class of the model.
    fn model_xml_id_references(session: &mut SessionInfo, model_name: &str, xml_id: &str) -> Vec<Location> {
        let Some(model) = session.model_mgr().get_model_key(model_name) else {
            return vec![];
        };
        let mut modules: Vec<_> = session.model_mgr()[model]
            .get_model_symbols(session.st(), None)
            .filter_map(|symbol| symbol.as_class_key())
            .filter_map(|class| session.st().find_module(class))
            .collect();
        modules.sort();
        modules.dedup();
        let mut locations = vec![];
        for module in modules {
            // only where the module has the id (a class of the model registers it)
            if ModuleSymbol::get_xml_id(session.st(), module, xml_id).is_some_and(|ids| !ids.is_empty(session.st())) {
                locations.extend(ReferenceFeature::xml_id_references(session, module, xml_id));
            }
        }
        locations
    }

    /// The modules that have a class of one of `models`.
    fn modules_of(session: &SessionInfo, models: &[OYarn]) -> Vec<ModuleKey> {
        let mut modules: Vec<ModuleKey> = models
            .iter()
            .filter_map(|model| session.model_mgr().get_model_key(model))
            .flat_map(|model| {
                session.model_mgr()[model]
                    .get_model_symbols(session.st(), None)
                    .collect::<Vec<_>>()
            })
            .filter_map(|symbol| symbol.as_class_key())
            .filter_map(|class| session.st().find_module(class))
            .collect();
        modules.sort();
        modules.dedup();
        modules
    }

    /// The XML ids that Odoo gives to the fields of the models (`field_<model>__<field>`) and to the values of their
    /// selections (`selection__<model>__<field>__<value>`), that are spelled in a file: those of the model that is renamed,
    /// or those of `fields` in all the models that have them. With the models they are of and the new id.
    fn generated_ids(
        session: &mut SessionInfo,
        target: &Target,
        fields: &HashSet<SymbolKey>,
        new_name: &str,
    ) -> Vec<(Vec<OYarn>, String, String)> {
        if !target.model && fields.is_empty() {
            return vec![];
        }
        let spelled = |model: &str| model.replace('.', "_");
        let mut found = vec![];
        for id in ReferenceFeature::generated_ids(session) {
            let (prefix, rest) = match id.strip_prefix("field_") {
                Some(rest) => ("field_", rest),
                None => ("selection__", id.strip_prefix("selection__").unwrap_or_default()),
            };
            if target.model {
                if let Some(rest) = rest
                    .strip_prefix(spelled(&target.name).as_str())
                    .filter(|rest| rest.starts_with("__"))
                {
                    let new_id = format!("{prefix}{}{rest}", spelled(new_name));
                    found.push((vec![oyarn!("{}", target.name)], id.clone(), new_id));
                }
                continue;
            }
            // `<model>__<field>`, with `__<value>` after it for a selection
            let name = format!("__{}", target.name);
            let Some((model, value)) = (match prefix {
                "field_" => rest.strip_suffix(name.as_str()).map(|model| (model, "")),
                _ => rest.split_once(format!("{name}__").as_str()),
            }) else {
                continue;
            };
            let models: Vec<OYarn> = session
                .model_mgr()
                .iter_models()
                .map(|(name, _)| name)
                .filter(|name| spelled(name) == model)
                .cloned()
                .collect();
            let models: Vec<OYarn> = models
                .into_iter()
                .filter(|model| {
                    XmlAstUtils::resolve_member_on_model(session, model, &target.name, None, false)
                        .iter()
                        .any(|symbol| fields.contains(symbol))
                })
                .collect();
            if !models.is_empty() {
                let value = if prefix == "field_" {
                    String::new()
                } else {
                    format!("__{value}")
                };
                found.push((models, id.clone(), format!("{prefix}{model}__{new_name}{value}")));
            }
        }
        found
    }

    /// A word of Python, that is no name.
    fn is_keyword(name: &str) -> bool {
        matches!(
            name,
            "False"
                | "None"
                | "True"
                | "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "try"
                | "while"
                | "with"
                | "yield"
        )
    }

    fn is_identifier(name: &str) -> bool {
        let mut chars = name.chars();
        chars.next().is_some_and(|c| c.is_alphabetic() || c == '_') && chars.all(|c| c.is_alphanumeric() || c == '_')
    }

    /// The name at the position, if it is a symbol of the workspace: an identifier, or the model
    /// name of a string (`'res.partner'`).
    fn target(session: &mut SessionInfo, params: &TextDocumentPositionParams) -> Option<Target> {
        let file = opened_file(session, &params.text_document.uri)?;
        let file_symbol = file.symbol_or_loader(session)?;
        let text = session.file_mgr()[file.info].text_document()?.contents().to_string();
        let offset = session.file_mgr()[file.info].position_to_offset(
            params.position.line,
            params.position.character,
            session.sync_odoo.encoding,
        );
        let is_name = |c: char| c.is_alphanumeric() || c == '_';
        let start = text[..offset.min(text.len())]
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_name(*c))
            .last()
            .map_or(offset, |(i, _)| i);
        let end = offset
            + text[offset.min(text.len())..]
                .chars()
                .take_while(|c| is_name(*c))
                .map(char::len_utf8)
                .sum::<usize>();
        let identifier = text.get(start..end)?.to_string();
        let is_python = session.file_mgr()[file.info].file_info_ast.ast.as_py_ast().is_some();
        // the cursor at the end of the name is on it
        let mut position = params.clone();
        if offset == end && start < end {
            position.position =
                session.file_mgr()[file.info].offset_to_position(start as u32, session.sync_odoo.encoding);
        }
        // a name of a function is known by its scope alone
        let mut declared_at = None;
        let mut local = None;
        if is_python && !identifier.is_empty() {
            let name_range = TextRange::new(TextSize::new(start as u32), TextSize::new(end as u32));
            // a keyword argument is the parameter of what is called, whatever else has its name here
            if let Some(named) = Self::named_by_keyword(session, file_symbol, file.info, &identifier, name_range) {
                let named = named?;
                let target = Self::target(session, &named)?;
                let range = session.file_mgr()[file.info].text_range_to_range(name_range, session.sync_odoo.encoding);
                return (target.name == identifier).then_some(Target {
                    keyword: Some(range),
                    ..target
                });
            }
            let scopes = PythonScopes::of_text(&text);
            let occurrence = scopes
                .at(TextSize::new(start as u32))
                .filter(|occurrence| occurrence.name == identifier);
            declared_at = occurrence
                .and_then(|occurrence| scopes.declaration_of_global(occurrence))
                .map(|range| {
                    session.file_mgr()[file.info].offset_to_position(range.start().to_u32(), session.sync_odoo.encoding)
                });
            // an element of `__all__` is what the file binds
            if let Some(occurrence) = occurrence
                && occurrence.kind == NameKind::All
                && let Some(binding) = scopes
                    .binding(occurrence)
                    .and_then(|scope| scopes.binding_of(scope, &identifier))
            {
                position.position = session.file_mgr()[file.info]
                    .offset_to_position(binding.range.start().to_u32(), session.sync_odoo.encoding);
            }
            if let Some(occurrence) = occurrence
                && let Some(scope) = scopes.binding(occurrence)
                && !matches!(scopes.kind(scope), ScopeKind::Module | ScopeKind::Class)
            {
                if !Self::is_editable(session, file_symbol.into()) {
                    return None;
                }
                let range =
                    session.file_mgr()[file.info].text_range_to_range(occurrence.range, session.sync_odoo.encoding);
                let target = Target {
                    name: identifier.clone(),
                    range,
                    keyword: None,
                    model: false,
                    class_models: None,
                    local: Some(scope),
                    xml_id: false,
                    alias: false,
                    position: position.clone(),
                    declared_at: None,
                };
                if !scopes
                    .bound_to(scope, &identifier)
                    .any(|occurrence| occurrence.kind.is_unaliased_import())
                {
                    return Some(target);
                }
                local = Some(target);
            }
        }
        let definitions = ReferenceFeature::definition_sources(
            session,
            file_symbol,
            file.info,
            position.position.line,
            position.position.character,
        )?;
        let symbols: Vec<SymbolKey> = definitions
            .iter()
            .filter_map(|d| match d.source {
                GotoSourceType::SymbolKey(symbol) => Some(symbol),
                _ => None,
            })
            .collect();
        if symbols.is_empty() || !symbols.iter().all(|&symbol| Self::is_editable(session, symbol)) {
            // what a function imports from elsewhere: a name of the function
            return local;
        }
        // an attribute set on a value that may be anything
        if symbols
            .iter()
            .any(|&symbol| Self::is_attribute_of_other(session, symbol))
        {
            return None;
        }
        // a member declared elsewhere too (an override of Odoo's): it cannot be renamed there
        if symbols.iter().any(|&symbol| {
            HierarchyFeature::same_member(session, symbol)
                .iter()
                .any(|&member| !Self::is_editable(session, member))
        }) {
            return None;
        }
        // a model name: the whole string around the cursor, in a data file also the whole text
        let model_names: Vec<String> = symbols
            .iter()
            .filter_map(|&symbol| match symbol {
                SymbolKey::Class(class) if symbol.typ() == SymType::CLASS => {
                    session.st()[class]._model.as_ref().map(|m| m.name.to_string())
                }
                SymbolKey::XmlRecord(record) => session.st().get_declared_model(record).map(|name| name.to_string()),
                _ => None,
            })
            .collect();
        let model_range = Self::quoted_around(&text, offset)
            .into_iter()
            .chain((!is_python).then(|| Self::dotted_around(&text, offset)))
            .find(|&(from, to)| {
                model_names
                    .iter()
                    .any(|model| text.get(from..to) == Some(model.as_str()))
            });
        let is_xml_id = symbols.iter().any(|symbol| symbol.as_xml_data_key().is_some());
        let names = ReferenceFeature::spelled_names_of(session, &symbols);
        // an XML id may have dashes
        let dashed = names
            .iter()
            .filter(|name| is_xml_id && name.contains('-'))
            .find_map(|name| {
                (offset.saturating_sub(name.len())..=offset)
                    .find(|&from| text.get(from..from + name.len()) == Some(name.as_str()))
                    .map(|from| (from, from + name.len()))
            });
        let (name, start, end, model) = match model_range {
            Some((from, to)) => (text[from..to].to_string(), from, to, true),
            None if dashed.is_some() => {
                let (from, to) = dashed.unwrap_or_default();
                (text[from..to].to_string(), from, to, false)
            }
            None if !identifier.is_empty() => (identifier, start, end, false),
            None => return None,
        };
        // a model that an `ir.model` record declares, and no class: its uses are not searched, it is not renamed
        if model && !symbols.iter().any(|&symbol| matches!(symbol, SymbolKey::Class(_))) {
            return None;
        }
        // Only the name of the symbol is renamed, not another word of what leads to it: the module of an XML id, a part
        // of the name of a model, `CDATA`. (In Python a name may be another one: `import a as b`.)
        if !model {
            if (!is_python || is_xml_id) && !names.contains(&name) {
                return None;
            }
            // a module is its file
            if symbols.iter().any(|&symbol| {
                !matches!(symbol.typ(), SymType::CLASS | SymType::FUNCTION | SymType::VARIABLE)
                    && symbol.as_xml_data_key().is_none()
                    && session.st().name(symbol).as_str() == name
            }) {
                return None;
            }
            // the module of an XML id, also when the id has its name
            if is_xml_id && text[end..].starts_with('.') {
                return None;
            }
            // Python names an XML id with its module: another string that is spelled alike is none (`values['group_x']`)
            if is_xml_id && is_python && !text[..start].ends_with('.') {
                return None;
            }
        }
        let range = session.file_mgr()[file.info].text_range_to_range(
            ruff_text_size::TextRange::new(
                ruff_text_size::TextSize::new(start as u32),
                ruff_text_size::TextSize::new(end as u32),
            ),
            session.sync_odoo.encoding,
        );
        let is_class = !model && symbols.iter().all(|symbol| symbol.typ() == SymType::CLASS);
        // a name that an import gives another one (`from m import Order as O`), also when it is bound otherwise too
        // (`except ImportError: O = None`)
        let renamed_import = symbols.iter().any(|&symbol| match symbol {
            SymbolKey::Class(_) | SymbolKey::Function(_) | SymbolKey::Variable(_) | SymbolKey::File(_) => {
                session.st().name(symbol).as_str() != name
            }
            _ => false,
        });
        let alias = !model && is_python && (!names.contains(&name) || renamed_import);
        Some(Target {
            name,
            range,
            keyword: None,
            model,
            class_models: is_class.then_some(model_names),
            local: None,
            xml_id: is_xml_id,
            alias,
            position,
            declared_at,
        })
    }

    /// Whether the attribute is one set on a value of a class that is not of the workspace: all values of the class have
    /// it then, also those that are something else (`Any`) or that give it to another object (a `Form` of Odoo's tests).
    fn is_attribute_of_other(session: &SessionInfo, symbol: SymbolKey) -> bool {
        let SymbolKey::Variable(variable) = symbol else {
            return false;
        };
        session
            .st()
            .ext_symbol_target(variable)
            .is_some_and(|target| matches!(target, SymbolKey::Class(_)) && !Self::is_editable(session, target))
    }

    /// Only what the workspace declares (or a file opened on its own): not Python, not a library, not Odoo itself.
    fn is_editable(session: &SessionInfo, symbol: SymbolKey) -> bool {
        let Some(file) = session.st().get_file(symbol) else {
            return false;
        };
        let entry = session.st().get_entry(file);
        let typ = session.ep_mgr()[entry].typ();
        !session.st().is_external(file.into())
            && (session.st().in_workspace(file.into())
                || matches!(typ, EntryPointType::CUSTOM | EntryPointType::UNTITLED))
    }

    /// A file of the workspace, the one the rename starts from, or one opened on its own.
    fn is_editable_file(session: &SessionInfo, uri: &Uri, from: &Uri) -> bool {
        if uri == from {
            return true;
        }
        let path = FileMgr::uri2pathname(uri.as_str());
        session.file_mgr().is_in_workspace(&path)
            || FileMgr::is_untitled(&path)
            || session.sync_odoo.opened_files.contains(&path)
            || session
                .ep_mgr()
                .custom_entry_points()
                .iter()
                .any(|&entry| session.ep_mgr()[entry].path() == path)
    }

    /// Whether the reference of a class named `name` at `range` is another name of it: its model in a string, an XML or a
    /// CSV value, also inside an expression (`self.env['note.note']`).
    fn names_model(
        text: &str,
        range: Range,
        name: &str,
        models: &[String],
        path: &str,
        encoding: PositionEncoding,
    ) -> bool {
        if models.is_empty() {
            return false;
        }
        if !(path.ends_with(".py") || path.ends_with(".pyi") || FileMgr::is_untitled(path)) {
            return true;
        }
        let index = LineIndex::from_source_text(text);
        let offset = |position: lsp_types::Position| {
            position_to_offset_with_line_index(&index, text, position.line, position.character, encoding)
        };
        let (from, to) = (offset(range.start), offset(range.end).min(text.len()));
        let Some(slice) = text.get(from..to) else { return false };
        let is_quote = |c: char| c == '\'' || c == '"';
        let quoted =
            slice.starts_with(is_quote) || (text[..from].ends_with(is_quote) && text[to..].starts_with(is_quote));
        if quoted {
            return slice.trim_matches(['\'', '"']) != name || models.iter().any(|model| model == name);
        }
        // the name itself, or the last of a dotted one
        slice != name && !slice.strip_suffix(name).is_some_and(|before| before.ends_with('.'))
    }

    /// The dotted name around `offset`.
    fn dotted_around(text: &str, offset: usize) -> (usize, usize) {
        let offset = offset.min(text.len());
        let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
        let start = text[..offset]
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_part(*c))
            .last()
            .map_or(offset, |(i, _)| i);
        let end = offset
            + text[offset..]
                .chars()
                .take_while(|c| is_part(*c))
                .map(char::len_utf8)
                .sum::<usize>();
        (start, end)
    }

    /// The content of the string literal around `offset`, on its line.
    fn quoted_around(text: &str, offset: usize) -> Vec<(usize, usize)> {
        let line_start = text[..offset.min(text.len())].rfind('\n').map_or(0, |i| i + 1);
        let line_end = text[offset.min(text.len())..]
            .find('\n')
            .map_or(text.len(), |i| offset + i);
        let line = &text[line_start..line_end];
        let at = offset - line_start;
        ['\'', '"']
            .into_iter()
            .filter_map(|quote| {
                let (before, after) = (line[..at].rfind(quote)?, line[at..].find(quote)?);
                Some((line_start + before + 1, line_start + at + after))
            })
            .collect()
    }

    fn text_of(session: &SessionInfo, path: &str) -> Option<String> {
        session
            .file_mgr()
            .get_file_info(path)
            .and_then(|info| {
                session.file_mgr()[info]
                    .text_document()
                    .map(|td| td.contents().to_string())
            })
            .or_else(|| crate::utils::read_source(path).ok())
    }

    /// The range of `name` in the reference at `range`: the reference itself, the inside of its
    /// quotes, or the segment of a dotted path (`'partner_id.name'`). `None` when it is not there. Positions are
    /// counted in the units the client asked for (`encoding`), the text searched in bytes.
    fn name_range(text: &str, range: Range, name: &str, model: bool, encoding: PositionEncoding) -> Option<Range> {
        let index = LineIndex::from_source_text(text);
        let offset = |position: lsp_types::Position| {
            position_to_offset_with_line_index(&index, text, position.line, position.character, encoding)
        };
        let (from, to) = (offset(range.start), offset(range.end).min(text.len()));
        let slice = text.get(from..to)?;
        let at = |start: usize| Range {
            start: offset_to_position_with_line_index(&index, text, from + start, encoding),
            end: offset_to_position_with_line_index(&index, text, from + start + name.len(), encoding),
        };
        if slice == name {
            return Some(range);
        }
        let inner = slice.trim_matches(['\'', '"']);
        let quote = slice.len() - slice.trim_start_matches(['\'', '"']).len();
        if inner == name {
            return Some(at(quote));
        }
        // the text of a field, `<![CDATA[res.partner]]>`
        if let Some(text) = slice
            .strip_prefix("<![CDATA[")
            .and_then(|text| text.strip_suffix("]]>"))
            && text.trim() == name
        {
            return Some(at("<![CDATA[".len() + text.len() - text.trim_start().len()));
        }
        if !model {
            // `obj.name` (an attribute expression), `'partner_id.name'` (a field path): the last
            // whole-word occurrence
            let is_name = |c: char| c.is_alphanumeric() || c == '_';
            let found = slice
                .match_indices(name)
                .filter(|(index, _)| {
                    !slice[..*index].chars().next_back().is_some_and(is_name)
                        && !slice[index + name.len()..].chars().next().is_some_and(is_name)
                })
                .last();
            if let Some((index, _)) = found {
                return Some(at(index));
            }
        }
        None
    }
}
