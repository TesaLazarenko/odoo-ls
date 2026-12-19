//! The checks of the templates of components (docs/work/js-impl/DESIGN-FG.md, G-2 to G-4): OLS05081 a tag that is not in the
//! `static components` of the owner of the template, OLS05082 a prop that the component does not declare, OLS05083 a required prop
//! that the tag leaves out, OLS05084 a name that the template reads and the component does not have.
//!
//! A report is made only from what is read in full: the props, the components and the chain of the class come from
//! [`crate::core::js_components`], which says when something was not understood, and then nothing is reported. What the checks
//! read is noted, so that a change of it checks the file again ([`crate::core::js_component_users`]).

use std::ops::Range;

use lsp_types::DiagnosticSeverity;

use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::js_components::{ClassRef, Dep, JsComponentMgr, text_of};
use crate::core::js_registry::is_test_path;
use crate::core::odoo::SyncOdoo;
use crate::core::symbols::symbol_keys::SymbolKey;
use crate::features::owl_virtual::{CollectedExpr, collect_for_checks, member_uses, uses_owl2};
use crate::features::xml_repair;
use crate::threads::SessionInfo;
use crate::utils::{HashSet, range_to_text_range};

/// Tags that Owl itself provides
const OWL_TAGS: &[&str] = &["Portal", "Suspense", "ErrorBoundary", "Transition"];

/// Names that a template of an Owl 2 component may read and that are no members
const GLOBALS: &[&str] = &[
    "JSON", "parseInt", "parseFloat", "isNaN", "isFinite", "Number", "String", "Boolean", "Intl", "Set", "Map", "Symbol", "Promise",
    "encodeURIComponent", "decodeURIComponent", "Infinity", "props", "env", "slots",
];

/// Whether the file is checked at all
fn is_checked(session: &SessionInfo, path: &str) -> bool {
    !(is_test_path(path)
        || path.contains("/static/lib/")
        || path.contains("o_spreadsheet")
        || crate::core::js_utils::is_vendored_path(path)
        || (!SyncOdoo::is_in_workspace_or_entry(session, path) && !session.sync_odoo.opened_files.iter().any(|opened| opened == path)))
}

/// The text of the start tag at `start`: up to the `>` that is not in a value
fn start_tag(text: &str, start: usize) -> &str {
    let bytes = text.as_bytes();
    let mut quote = 0u8;
    let mut i = start;
    while i < bytes.len() {
        let c = bytes[i];
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'>' {
            return &text[start..=i];
        }
        i += 1;
    }
    &text[start..]
}

/// Whether the name that ends at `end` is the left side of an assignment
fn is_assigned(text: &str, end: usize) -> bool {
    let rest = text.get(end..).unwrap_or_default().trim_start();
    rest.starts_with('=') && !rest.starts_with("==") && !rest.starts_with("=>")
}

/// The values of the `t-name` and `t-inherit` attributes of the text (a template that inherits is that of its base), read without a
/// parse. `None` when one of them is not read as a plain quoted value (an entity in it, an odd spelling): the file is parsed then.
fn template_names(text: &str) -> Option<Vec<&str>> {
    let mut names = vec![];
    for attribute in ["t-name", "t-inherit"] {
        for (at, _) in text.match_indices(attribute) {
            let rest = &text[at + attribute.len()..];
            // `t-inherit-mode` and the like are other attributes
            if rest.chars().next().is_some_and(|c| c == '-' || c.is_alphanumeric() || c == '_') {
                continue;
            }
            let rest = rest.trim_start().strip_prefix('=')?.trim_start();
            let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
            let end = rest[1..].find(quote)?;
            let value = &rest[1..1 + end];
            if value.contains('&') {
                return None;
            }
            names.push(value);
        }
    }
    Some(names)
}

/// The name of the attribute whose value starts at `start`
fn attribute_before(text: &str, start: usize) -> &str {
    let before = text.get(..start).unwrap_or_default();
    let Some(before) = before.strip_suffix('"').or_else(|| before.strip_suffix('\'')) else { return "" };
    let Some(before) = before.strip_suffix('=') else { return "" };
    let begin = before.rfind(|c: char| c.is_whitespace()).map_or(0, |at| at + 1);
    &before[begin..]
}

struct Checks<'s, 't> {
    session: &'s SessionInfo<'t>,
    owl2: bool,
    set_names: HashSet<String>,
    out: Vec<Diag>,
    /// The subclasses of an owner that render its template, found once for the file
    subclass_cache: std::cell::RefCell<crate::utils::HashMap<ClassRef, Vec<ClassRef>>>,
}

pub fn validate_xml(session: &mut SessionInfo, path: &str, text: &str, file: SymbolKey) -> Vec<Diag> {
    if !text.contains("t-name") && !text.contains("t-inherit") {
        return vec![];
    }
    if !is_checked(session, path) {
        return vec![];
    }
    // no template of the file has an owner: nothing to check, and no tree or expressions to build; the names are noted all the same
    let names = template_names(text).unwrap_or_default();
    if !names.is_empty() && !names.iter().any(|name| session.sync_odoo.component_mgr.components_by_template(name).next().is_some()) {
        session.sync_odoo.js_components.start_noting();
        for name in names {
            session.sync_odoo.js_components.note_read(Dep::Template(name.to_string()));
        }
        let deps = session.sync_odoo.js_components.take_noted();
        let mut users = std::mem::take(&mut session.sync_odoo.component_users);
        users.note(session, deps, file);
        session.sync_odoo.component_users = users;
        return vec![];
    }
    let mut buffer = String::new();
    let Some(tree) = xml_repair::parse(text, &mut buffer) else { return vec![] };
    if tree.repaired {
        return vec![];
    }
    let collected = collect_for_checks(session, text, &tree);
    if collected.is_empty() {
        return vec![];
    }
    // the elements that inherit a template: what they hold has no owner of its own
    let inherited: Vec<Range<usize>> = tree.document.descendants().filter(|node| node.is_element() && node.has_attribute("t-inherit")).map(|node| node.range()).collect();
    let mut templates: Vec<(&str, Vec<&CollectedExpr>)> = vec![];
    for expr in &collected {
        match templates.iter_mut().find(|(name, _)| *name == expr.template_name) {
            Some((_, exprs)) => exprs.push(expr),
            None => templates.push((&expr.template_name, vec![expr])),
        }
    }
    session.sync_odoo.js_components.start_noting();
    // a template without an owner is not checked: only its name is noted, as the check of one does
    templates.retain(|(name, _)| {
        let owned = session.sync_odoo.component_mgr.components_by_template(name).next().is_some();
        if !owned {
            session.sync_odoo.js_components.note_read(Dep::Template(name.to_string()));
        }
        owned
    });
    let owl2 = uses_owl2(session);
    // Owl 2: a name that the file sets (`t-set`, `t-as`, `t-slot-scope`) may be read where it is set later or by a call: not a member
    let mut set_names: HashSet<String> = HashSet::default();
    if owl2 && !templates.is_empty() {
        for node in tree.document.descendants().filter(|node| node.is_element()) {
            for attribute in ["t-set", "t-as", "t-slot-scope"] {
                if let Some(name) = node.attribute(attribute) {
                    set_names.insert(name.to_string());
                    if attribute == "t-as" {
                        for suffix in ["_index", "_value", "_first", "_last", "_parity", "_even", "_odd"] {
                            set_names.insert(format!("{name}{suffix}"));
                        }
                    }
                }
            }
        }
    }
    let mut checks = Checks { session: &*session, owl2, set_names, out: vec![], subclass_cache: Default::default() };
    for (name, exprs) in templates {
        checks.template(text, name, &exprs, &inherited);
    }
    let out = checks.out;
    let deps = session.sync_odoo.js_components.take_noted();
    let mut users = std::mem::take(&mut session.sync_odoo.component_users);
    users.note(session, deps, file);
    session.sync_odoo.component_users = users;
    out
}

impl Checks<'_, '_> {
    fn mgr(&self) -> &JsComponentMgr {
        &self.session.sync_odoo.js_components
    }

    /// The class that owns the template: the only one that names it
    fn owner(&self, name: &str) -> Option<ClassRef> {
        self.mgr().note_read(Dep::Template(name.to_string()));
        let mut owners = self.session.sync_odoo.component_mgr.components_by_template(name);
        let owner = owners.next()?;
        if owners.next().is_some() || !is_owner_checked(&owner.file_path) {
            return None;
        }
        Some(ClassRef { path: owner.file_path.clone(), name: owner.class_name.clone() })
    }

    fn template(&mut self, text: &str, name: &str, exprs: &[&CollectedExpr], inherited: &[Range<usize>]) {
        let Some(owner) = self.owner(name) else { return };
        // a class whose file does not parse: nothing is said of its template
        if self.mgr().file_of(&owner.path).is_none_or(|file| file.broken) {
            return;
        }
        let mut components = None;
        for expr in exprs {
            let Some(tag) = &expr.tag else { continue };
            let (Some(range), Some(tag_name)) = (&tag.name, &tag.name_text) else { continue };
            if tag.dynamic.is_some() || tag_name.contains('.') || OWL_TAGS.contains(&tag_name.as_str()) || start_tag(text, tag.start).contains(" position=") {
                continue;
            }
            let known = components.get_or_insert_with(|| self.mgr().components_of(self.session, &owner));
            match known.entries.get(tag_name.as_str()) {
                None => {
                    if known.complete && !self.in_subclasses(&owner, tag_name) {
                        let names: Vec<String> = known.entries.keys().cloned().collect();
                        self.report(DiagnosticCode::OLS05081, &[tag_name, &owner.name], range.clone(), tag_name, names);
                    }
                }
                Some(Some(child)) => {
                    let child = child.clone();
                    self.props(text, tag, &child, range.clone());
                }
                Some(None) => {}
            }
        }
        self.members(text, name, &owner, exprs, inherited);
    }

    /// The classes that extend `owner` and render its template: those of its file, and the subclasses of the index
    fn subclasses(&self, owner: &ClassRef) -> Vec<ClassRef> {
        if let Some(found) = self.subclass_cache.borrow().get(owner) {
            return found.clone();
        }
        let found = self.subclasses_uncached(owner);
        self.subclass_cache.borrow_mut().insert(owner.clone(), found.clone());
        found
    }

    fn subclasses_uncached(&self, owner: &ClassRef) -> Vec<ClassRef> {
        let session = self.session;
        self.mgr().note_read(Dep::Subclasses);
        let mut found: Vec<ClassRef> = self.mgr().classes_in(&owner.path);
        for sub in session.sync_odoo.component_mgr.subclasses_of_files(session, std::slice::from_ref(&owner.path)) {
            if sub.template.is_some() {
                continue;
            }
            found.push(ClassRef { path: sub.file_path.clone(), name: sub.class_name.clone() });
        }
        found.retain(|class| class != owner && !self.mgr().has_own_template(class) && self.mgr().chain(session, class).0.contains(owner));
        found.dedup();
        found
    }

    /// Whether a subclass that renders the template has the tag in its components, or may have it
    fn in_subclasses(&self, owner: &ClassRef, tag: &str) -> bool {
        self.subclasses(owner).iter().any(|class| {
            let found = self.mgr().components_of(self.session, class);
            !found.complete || found.entries.contains_key(tag)
        })
    }

    fn report(&mut self, code: DiagnosticCode, params: &[&str], range: Range<usize>, name: &str, candidates: Vec<String>) {
        if let Some(diag) = create_diag(self.session, code, params, range_to_text_range(range)) {
            self.out.push(diag.with_suggestions(name, candidates));
        }
    }

    fn props(&mut self, text: &str, tag: &crate::features::owl_virtual::CollectedTag, child: &ClassRef, name_range: Range<usize>) {
        let session = self.session;
        let info = self.mgr().props_of(session, child);
        if !info.complete || !info.declared || info.star || info.mutated || tag.t_props.is_some() || start_tag(text, tag.start).contains(" t-props") {
            return;
        }
        let mut given: HashSet<&str> = tag.attrs.iter().map(|attr| attr.key.as_str()).collect();
        if tag.has_content {
            given.insert("slots");
        }
        let owl2 = self.owl2;
        let tag_name = tag.name_text.clone().unwrap_or_default();
        let child_name = child.name.clone();
        let mut unknown = vec![];
        for attr in &tag.attrs {
            let key = attr.key.as_str();
            if info.names.contains_key(key) || info.patch_added.contains(key) || key == "slots" {
                continue;
            }
            unknown.push((key.to_string(), attr.name_start..attr.name_start + key.len()));
        }
        let mut known_names: Option<Vec<String>> = None;
        for (key, range) in unknown {
            if !owl2 && self.word_of_component(child, &key) {
                continue;
            }
            let names = known_names.get_or_insert_with(|| info.names.keys().cloned().collect()).clone();
            if let Some(mut diag) = create_diag(session, DiagnosticCode::OLS05082, &[&key, &child_name], range_to_text_range(range)) {
                // Owl 3 does not check the props at run time: an Info, while the setting is the default
                if !owl2 && !session.sync_odoo.config.diagnostic_settings().contains_key(&DiagnosticCode::OLS05082) {
                    diag = diag.with_severity(DiagnosticSeverity::INFORMATION);
                }
                self.out.push(diag.with_suggestions(&key, names));
            }
        }
        if info.defaults_unreadable {
            return;
        }
        let mut required: Vec<&String> = info.names.iter().filter(|(_, (r2, r3))| if owl2 { *r2 } else { *r3 }).map(|(name, _)| name).collect();
        required.sort();
        for prop in required {
            if given.contains(prop.as_str()) || info.defaults.contains(prop) || info.patch_added.contains(prop) || prop == "slots" {
                continue;
            }
            let _ = &tag_name;
            if let Some(diag) = create_diag(session, DiagnosticCode::OLS05083, &[prop, &child_name], range_to_text_range(name_range.clone())) {
                self.out.push(diag);
            }
        }
    }

    /// Whether the word is in the file of the class, of the classes it extends, or in their patches
    fn word_of_component(&self, class: &ClassRef, word: &str) -> bool {
        let session = self.session;
        self.mgr().note_read(Dep::Patches);
        let (chain, _) = self.mgr().chain(session, class);
        let mut files: Vec<String> = chain.iter().map(|member| member.path.clone()).collect();
        for member in &chain {
            files.extend(session.sync_odoo.js_patches.patch_files_targeting(session, &member.path));
        }
        files.sort();
        files.dedup();
        files.iter().any(|path| self.mgr().has_word(path, word, || text_of(session, path)))
    }

    fn members(&mut self, text: &str, template: &str, owner: &ClassRef, exprs: &[&CollectedExpr], inherited: &[Range<usize>]) {
        let session = self.session;
        let mut names: Vec<(String, Range<usize>)> = vec![];
        for expr in exprs {
            if inherited.iter().any(|range| range.contains(&expr.xml_byte_start)) {
                continue;
            }
            if expr.is_component_tag || expr.is_ref || attribute_before(text, expr.xml_byte_start).ends_with(".signal") {
                continue;
            }
            match &expr.tag {
                // the props of a component that is not named: what they read is not judged
                Some(tag) if tag.dynamic.is_some() => {}
                Some(tag) => {
                    // Owl 2 reads the `class` of a tag as the text of a class more often than not: its names are not members
                    let values = tag.attrs.iter().filter(|attr| !(self.owl2 && attr.key == "class")).filter_map(|attr| attr.value.as_ref()).chain(tag.t_props.iter()).chain(tag.dynamic.iter());
                    for (start, value) in values {
                        names.extend(member_uses(value, *start, &expr.locals, self.owl2));
                    }
                }
                None if !expr.text.trim().is_empty() => names.extend(member_uses(&expr.text, expr.xml_byte_start, &expr.locals, self.owl2)),
                None => {}
            }
        }
        // a member that an expression assigns (`ref => this.input = ref`) is known, and so are its reads
        let assigned: HashSet<String> = names.iter().filter(|(_, range)| is_assigned(text, range.end)).map(|(name, _)| name.clone()).collect();
        names.retain(|(name, _)| !assigned.contains(name) && !self.set_names.contains(name) && !GLOBALS.contains(&name.as_str()) && !crate::core::js_patches::OWL_NAMES.contains(&name.as_str()));
        if names.is_empty() {
            return;
        }
        let (chain, whole) = self.mgr().chain(session, owner);
        if !whole || chain.iter().any(|member| self.mgr().file_of(&member.path).is_none_or(|file| file.broken) || self.mgr().assigns_this(member)) {
            return;
        }
        let chain_paths: Vec<String> = chain.iter().map(|member| member.path.clone()).collect();
        let mut files: Vec<String> = chain_paths.clone();
        let mut checked = false;
        let mut called: Option<bool> = None;
        let mut candidates: Option<Vec<String>> = None;
        for (name, range) in names {
            // a read of the member (`this.m()`) does not make it known: only a place that may define it
            let in_files = |files: &[String], name: &str| files.iter().any(|path| self.mgr().has_member_def(path, name, || text_of(session, path)));
            if in_files(&chain_paths, &name) {
                continue;
            }
            // the rarer places, read once and only when a name is not found at once
            if !checked {
                checked = true;
                self.mgr().note_read(Dep::Patches);
                for member in &chain {
                    files.extend(session.sync_odoo.js_patches.patch_files_targeting(session, &member.path));
                }
                files.extend(session.sync_odoo.js_patches.files_with_unresolved_patch(session));
                for class in self.subclasses(owner) {
                    files.push(class.path);
                }
                files.sort();
                files.dedup();
            }
            if in_files(&files, &name) {
                continue;
            }
            // a template that another template calls runs with the component of the caller
            let is_called = *called.get_or_insert_with(|| crate::features::owl_callers::CallerIndex::new(session).is_called(template));
            if is_called {
                return;
            }
            let all = candidates.get_or_insert_with(|| {
                let mut all: Vec<String> = vec![];
                for path in &chain_paths {
                    if let Some(text) = self.mgr().text(path, || text_of(session, path)) {
                        all.extend(crate::core::js_components::words_of(&text));
                    }
                }
                all
            });
            let suggestions = all.clone();
            self.report(DiagnosticCode::OLS05084, &[&name, &owner.name], range, &name, suggestions);
        }
    }
}

/// A class of the tests or of a library owns no template that is checked
fn is_owner_checked(path: &str) -> bool {
    !(is_test_path(path) || path.contains("/static/lib/") || crate::core::js_utils::is_vendored_path(path))
}
