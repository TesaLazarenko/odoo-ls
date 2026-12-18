//! Templates that no component names, but another template calls (`<t t-call="x"/>`), or a component names by a string of its
//! static fields (C6 of docs/work/js-impl/DESIGN-D.md).
//!
//! Such a template runs with the `this` of the component that renders the template that calls it, and sees the variables of the
//! call: [`called_by`] finds that component, and the variables that all its calls agree on. It asks only the index and the XML of
//! the callers (no TypeScript), and is bounded: [`MAX_TEMPLATES`] templates, depth [`MAX_DEPTH`], [`MAX_FILES`] files parsed.
//! There is no cache, so nothing can be stale. Several callers that are no kin of each other give no answer: a guess would
//! give wrong definitions.

use crate::core::component_mgr::ComponentKey;
use crate::core::symbols::storage::XmlDataParent;
use crate::features::owl_virtual::{extract_foreach_local, extract_slot_scope_local, extract_tset_local, TemplateLocal};
use crate::features::owl_xml_utils::template_name_of;
use crate::features::xml_repair;
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet};

/// Templates visited while looking for the callers of one template
pub(crate) const MAX_TEMPLATES: usize = 64;
/// Calls followed up: the caller of the caller...
pub(crate) const MAX_DEPTH: usize = 8;
/// XML files of callers parsed for the variables of their calls: the calls of the others are unknown
pub(crate) const MAX_FILES: usize = 8;

/// The offset of a variable that is declared in another file than the template that sees it: it has no place there.
pub(crate) const FOREIGN: usize = usize::MAX;

/// Who renders a template that no component names.
pub(crate) enum CalledBy {
    /// One component, or the base of the related ones; the variables the calls agree on
    Found { component: ComponentKey, locals: Vec<TemplateLocal> },
    /// Several components that are no kin of each other
    // read by the diagnostics of package G
    #[allow(dead_code)]
    Ambiguous,
    /// Nobody renders it, as far as the index knows
    #[allow(dead_code)]
    NotFound,
}

/// A call of the template, in the file `path`, with the variables in scope at it.
struct CallSite {
    path: String,
    locals: Vec<TemplateLocal>,
}

/// A template that calls: the file it is in and its name (`t-name`, or the `t-inherit` target of an extension)
#[derive(Clone)]
struct Caller {
    path: String,
    template: String,
}

/// Everything one search needs.
struct Search<'a> {
    callers: &'a CallerIndex,
    seen: HashSet<String>,
    /// The texts of the files read, `None` for one that cannot be read
    texts: HashMap<String, Option<String>>,
    owl3: bool,
    /// A caller that was not read: what it binds is unknown
    unread: bool,
    /// The names that the calls further up bind: no business of the template, but not the component's members either
    outer: Vec<String>,
}

/// The component that renders `template`, and the variables of the calls. `this_path`: the XML file of the template, whose
/// declarations are in it (the ones of another file have no place there).
pub(crate) fn called_by(session: &mut SessionInfo, template: &str, this_path: &str, owl2: bool) -> CalledBy {
    called_by_in(session, &CallerIndex::new(session), template, this_path, owl2)
}

/// The templates that call a template, by the name of the called one: read once for all the questions of a request.
pub(crate) struct CallerIndex(HashMap<String, Vec<Caller>>);

impl CallerIndex {
    /// Whether some template calls `template`
    pub(crate) fn is_called(&self, template: &str) -> bool {
        self.0.contains_key(template)
    }

    pub(crate) fn new(session: &SessionInfo) -> Self {
        let mut by_called: HashMap<String, Vec<Caller>> = HashMap::default();
        for (_, template) in session.st().iter_xml_templates() {
            if template.t_calls.is_empty() {
                continue;
            }
            let XmlDataParent::XmlFile(xml_file) = template.parent() else { continue };
            let Some(caller) = template.t_name.as_ref().or(template.t_inherit.as_ref()).map(|(caller, _)| caller.to_string()) else { continue };
            let path = session.st()[xml_file].path.clone();
            let mut seen: HashSet<&str> = HashSet::default();
            for (called, _) in template.t_calls.iter() {
                if seen.insert(called.as_str()) {
                    by_called.entry(called.to_string()).or_default().push(Caller { path: path.clone(), template: caller.clone() });
                }
            }
        }
        CallerIndex(by_called)
    }
}

/// [`called_by`] with the index of the callers already read.
pub(crate) fn called_by_in(session: &mut SessionInfo, index: &CallerIndex, template: &str, this_path: &str, owl2: bool) -> CalledBy {
    let mut search = Search { callers: index, seen: HashSet::default(), texts: HashMap::default(), owl3: !owl2, unread: false, outer: vec![] };
    let mut sites = vec![];
    let keys = candidates(session, &mut search, template, 0, &mut sites);
    if keys.is_empty() {
        return CalledBy::NotFound;
    }
    match session.sync_odoo.component_mgr.common_base(session, &keys) {
        Some(component) => {
            let any = |name: &str| TemplateLocal::SetBody { name: name.to_string(), decl_offset: FOREIGN };
            let mut locals = agreed_locals(sites, this_path);
            if search.unread {
                locals = locals.iter().map(|local| any(local.name())).collect();
            }
            for name in &search.outer {
                if !locals.iter().any(|local| local.name() == name) {
                    locals.push(any(name));
                }
            }
            CalledBy::Found { component, locals }
        }
        None => CalledBy::Ambiguous,
    }
}

/// The components that may render `name`, in order of discovery. The variables of the calls of the first level go to `sites`.
fn candidates(session: &mut SessionInfo, search: &mut Search<'_>, name: &str, depth: usize, sites: &mut Vec<CallSite>) -> Vec<ComponentKey> {
    if depth > MAX_DEPTH || search.seen.len() >= MAX_TEMPLATES || !search.seen.insert(name.to_string()) {
        return vec![];
    }
    let mut keys = session.sync_odoo.component_mgr.keys_with_static_template(name);
    for caller in search.callers.0.get(name).cloned().unwrap_or_default() {
        let found = call_sites(session, search, &caller, name);
        search.unread |= found.is_none();
        // a template whose every call changes `this` renders nothing of the caller; a file that was not read counts as one that calls
        if found.as_ref().is_some_and(Vec::is_empty) {
            continue;
        }
        if let Some(found) = found {
            if depth == 0 {
                sites.extend(found);
            } else {
                search.outer.extend(found.iter().flat_map(|site| site.locals.iter().map(|local| local.name().to_string())));
            }
        }
        // a call of the template in itself binds variables too (with other values), and renders nothing else
        if caller.template == name {
            continue;
        }
        let own = session.sync_odoo.component_mgr.key_for_template(session, &caller.template);
        match own {
            Some(key) => keys.push(key),
            None => keys.extend(candidates(session, search, &caller.template, depth + 1, &mut vec![])),
        }
    }
    let mut unique = vec![];
    for key in keys {
        if !unique.contains(&key) {
            unique.push(key);
        }
    }
    unique
}

/// The text of a file: the open buffer, else the disk.
pub(crate) fn read_xml(session: &SessionInfo, path: &str) -> Option<String> {
    if let Some(file_info) = session.file_mgr().get_file_info(path)
        && let Some(td) = session.file_mgr()[file_info].text_document()
    {
        return Some(td.contents().to_string());
    }
    std::fs::read_to_string(path).ok()
}

/// The calls of `target` in the template of the caller, that keep `this` (no `t-call-context`). `None`: the file is not read
/// (over the bound, or unreadable).
fn call_sites(session: &SessionInfo, search: &mut Search<'_>, caller: &Caller, target: &str) -> Option<Vec<CallSite>> {
    if !search.texts.contains_key(&caller.path) {
        if search.texts.len() >= MAX_FILES {
            return None;
        }
        search.texts.insert(caller.path.clone(), read_xml(session, &caller.path));
    }
    let xml = search.texts.get(&caller.path)?.as_ref()?;
    let mut buffer = String::new();
    let tree = xml_repair::parse(xml, &mut buffer)?;
    let mut sites = vec![];
    for node in tree.document.descendants().filter(|node| node.is_element() && template_name_of(*node) == Some(caller.template.as_str())) {
        walk(node, xml, &[], target, search.owl3, &caller.path, &mut sites);
    }
    Some(sites)
}

/// Walk the template as `collect_exprs` does, the variables in scope, and note the calls of `target`.
fn walk(node: roxmltree::Node, xml: &str, scope: &[TemplateLocal], target: &str, owl3: bool, path: &str, out: &mut Vec<CallSite>) {
    if !node.is_element() {
        return;
    }
    let mut inner = scope.to_vec();
    if let Some(local) = extract_foreach_local(node, xml) {
        inner.push(local);
    }
    if node.attribute("t-call") == Some(target) && !node.has_attribute("t-call-context") {
        let mut locals = inner.clone();
        if owl3 {
            // the attributes of the call are variables; its body is lazy
            for attr in node.attributes().filter(|attr| !attr.name().starts_with("t-") && attr.name() != "class") {
                let Some(value) = xml.get(attr.range_value()) else { continue };
                // `name.translate="Text"` is the string, under the name without the suffix
                let (name, suffix) = attr.name().split_once('.').unwrap_or((attr.name(), ""));
                let value = if suffix == "translate" { serde_json::Value::from(value).to_string() } else { value.to_string() };
                locals.push(TemplateLocal::Set { name: name.to_string(), value, decl_offset: attr.range().start });
            }
        } else {
            for child in node.children().filter(|child| child.is_element()) {
                if let Some(local) = extract_tset_local(child, xml) {
                    locals.push(local);
                }
            }
        }
        out.push(CallSite { path: path.to_string(), locals });
    }
    let mut siblings = inner;
    if let Some(local) = extract_slot_scope_local(node) {
        siblings.push(local);
    }
    for child in node.children() {
        walk(child, xml, &siblings, target, owl3, path, out);
        if child.is_element() && let Some(local) = extract_tset_local(child, xml) {
            siblings.push(local);
        }
    }
}

/// What a local is, for the comparison between calls: the kind, the name and the text.
fn identity(local: &TemplateLocal) -> (u8, &str, &str) {
    match local {
        TemplateLocal::Set { name, value, .. } => (0, name, value),
        TemplateLocal::SetBody { name, .. } => (1, name, ""),
        TemplateLocal::Foreach { name, collection, .. } => (2, name, collection),
    }
}

/// The same local with a declaration that is nowhere in this file.
fn foreign(local: &TemplateLocal) -> TemplateLocal {
    match local.clone() {
        TemplateLocal::Set { name, value, .. } => TemplateLocal::Set { name, value, decl_offset: FOREIGN },
        TemplateLocal::SetBody { name, .. } => TemplateLocal::SetBody { name, decl_offset: FOREIGN },
        TemplateLocal::Foreach { name, collection, .. } => TemplateLocal::Foreach { name, collection, decl_offset: FOREIGN },
    }
}

/// The variables that every call has with the same text; a name that the calls bind differently is an `any`. A call in another file than
/// `this_path` has declarations that are no place of this file.
fn agreed_locals(sites: Vec<CallSite>, this_path: &str) -> Vec<TemplateLocal> {
    let sites: Vec<Vec<TemplateLocal>> = sites
        .into_iter()
        .map(|site| if site.path == this_path { site.locals } else { site.locals.iter().map(foreign).collect() })
        .collect();
    let Some(first) = sites.first() else { return vec![] };
    let last_of = |locals: &[TemplateLocal], name: &str| locals.iter().rev().find(|local| local.name() == name).cloned();
    let mut agreed: Vec<TemplateLocal> = vec![];
    let mut done: HashSet<String> = HashSet::default();
    for site in &sites {
        for local in site {
            let name = local.name();
            if !done.insert(name.to_string()) {
                continue;
            }
            let ours = last_of(first, name);
            let all_agree = ours.as_ref().is_some_and(|ours| sites.iter().all(|other| last_of(other, name).is_some_and(|theirs| identity(&theirs) == identity(ours))));
            match ours.filter(|_| all_agree) {
                Some(local) => agreed.push(local),
                None => agreed.push(TemplateLocal::SetBody { name: name.to_string(), decl_offset: FOREIGN }),
            }
        }
    }
    agreed
}

/// `names` and the templates they call (and those call...) that no component names, within the bounds of the search.
pub(crate) fn closure_names(session: &SessionInfo, names: &[String]) -> Vec<String> {
    let mut by_name: HashMap<String, Vec<String>> = HashMap::default();
    for (_, template) in session.st().iter_xml_templates() {
        let Some(name) = template.t_name.as_ref().or(template.t_inherit.as_ref()).map(|(name, _)| name.to_string()) else { continue };
        by_name.entry(name).or_default().extend(template.t_calls.iter().map(|(called, _)| called.to_string()));
    }
    let mut all: Vec<String> = names.to_vec();
    let mut frontier = names.to_vec();
    for _ in 0..MAX_DEPTH {
        let mut next = vec![];
        for name in &frontier {
            for called in by_name.get(name).into_iter().flatten() {
                if all.len() >= MAX_TEMPLATES || all.contains(called) || session.sync_odoo.component_mgr.key_for_template(session, called).is_some() {
                    continue;
                }
                all.push(called.clone());
                next.push(called.clone());
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(name: &str, value: &str) -> TemplateLocal {
        TemplateLocal::Set { name: name.into(), value: value.into(), decl_offset: 3 }
    }

    fn site(path: &str, locals: Vec<TemplateLocal>) -> CallSite {
        CallSite { path: path.into(), locals }
    }

    #[test]
    fn calls_that_agree_keep_the_variable_and_the_others_make_it_an_any() {
        let sites = vec![
            site("/a.xml", vec![set("x", "this.a"), set("y", "this.b")]),
            site("/a.xml", vec![set("x", "this.a"), set("y", "this.c")]),
        ];
        let locals = agreed_locals(sites, "/a.xml");
        assert_eq!(locals.len(), 2);
        assert!(matches!(&locals[0], TemplateLocal::Set { name, decl_offset: 3, .. } if name == "x"));
        assert!(matches!(&locals[1], TemplateLocal::SetBody { name, .. } if name == "y"));
    }

    #[test]
    fn a_variable_of_another_file_has_no_place_here() {
        let locals = agreed_locals(vec![site("/caller.xml", vec![set("x", "this.a")])], "/parts.xml");
        assert!(matches!(&locals[0], TemplateLocal::Set { decl_offset, .. } if *decl_offset == FOREIGN));
    }

    #[test]
    fn a_variable_that_one_call_lacks_is_an_any() {
        let sites = vec![site("/a.xml", vec![set("x", "this.a")]), site("/a.xml", vec![])];
        assert!(matches!(&agreed_locals(sites, "/a.xml")[0], TemplateLocal::SetBody { .. }));
    }
}
