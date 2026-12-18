use ruff_text_size::{TextRange, TextSize};
use slotmap::{new_key_type, SlotMap};

use crate::{
    core::{
        js_arch_builder::{
            ComponentDescriptor, ForeignMap, JsExportKind, JsImportKind, JsTemplateRef, SuperClassRef,
        },
        js_import_graph::resolve_import_specifier,
        js_last_good::{moved, relocate},
    },
    threads::SessionInfo,
    utils::{HashMap, HashSet},
};

new_key_type! { pub struct ComponentKey; }

/// `text` has the class `name` at `range`: `class Name`, and the name ends there
fn class_name_fits(text: &str, range: TextRange, name: &str) -> bool {
    let (start, end) = (range.start().to_usize(), range.end().to_usize());
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    text.get(start..end) == Some(name)
        && !text[end..].starts_with(is_word)
        && text[..start].trim_end().strip_suffix("class").is_some_and(|before| !before.ends_with(is_word))
}

/// `text` has the string `name` at `range`, between equal quotes
fn quoted_name_fits(text: &str, range: TextRange, name: &str) -> bool {
    let (start, end) = (range.start().to_usize(), range.end().to_usize());
    text.get(start..end) == Some(name)
        && start > 0
        && matches!((text[..start].chars().next_back(), text[end..].chars().next()), (Some(a), Some(b)) if a == b && matches!(a, '"' | '\'' | '`'))
}

/// How many records of a file that its broken text does not hold (yet) are kept to find them again
const MAX_LOST: usize = 8;

/// A record of a file that does not parse, whose class or template name is not in the text now (it is being edited): the
/// next text that holds it gives it back. `stub` is the live record that has the class but lost the template.
#[derive(Debug, Clone)]
struct LostComponent {
    descriptor: ComponentDescriptor,
    stub: Option<ComponentKey>,
}

// Makes private functions unit-testable without needing to take session
trait ImportResolver {
    fn resolve(&self, specifier: &str, importer: &str) -> Option<String>;
}

impl ImportResolver for SessionInfo<'_> {
    fn resolve(&self, specifier: &str, importer: &str) -> Option<String> {
        resolve_import_specifier(self, specifier, importer)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ComponentMgr {
    // storage
    descriptors: SlotMap<ComponentKey, ComponentDescriptor>,
    // keyed by file path
    by_file: HashMap<String, Vec<ComponentKey>>,
    // keyed by template name
    by_template: HashMap<String, Vec<ComponentKey>>,
    // keyed by file path: the records a file that does not parse has lost, at most `MAX_LOST` of a file
    lost: HashMap<String, Vec<LostComponent>>,
    // keyed by file path: the maps `components` the file gives to classes of other files
    foreign_maps: HashMap<String, Vec<ForeignMap>>,
}

impl ComponentMgr {
    pub fn index_file(&mut self, path: &str, descriptors: Vec<ComponentDescriptor>) {
        self.forget_file(path);
        if descriptors.is_empty() { return; }
        let by_file_entry = self.by_file.entry(path.to_string()).or_default();
        for descriptor in descriptors {
            debug_assert_eq!(descriptor.file_path, path);
            let template_name = descriptor.template.as_ref().map(|t| t.t_name.clone());
            // add to storage
            let component_key = self.descriptors.insert(descriptor);
            // add to by_file map
            by_file_entry.push(component_key);
            // add to by_templates map
            if let Some(template) = template_name {
                self.by_template.entry(template).or_default().push(component_key);
            }
        }
    }

    /// The file does not parse (`ParsedJs::fatal`): its components stay, with their offsets moved to the text it has
    /// now (`previous`: the text before the change, if it is known; see [`crate::core::js_last_good::relocate`]). A class
    /// whose name is not in the text any more (or only at the place of another class) is kept apart in `lost` and given back
    /// when a text holds it again; a template string that is not in the text is taken from its class the same way.
    pub fn keep_file(&mut self, path: &str, previous: Option<&str>, text: &str) {
        let mut kept = vec![];
        // two records never hold one place
        let mut taken: HashSet<u32> = HashSet::default();
        let keys = self.by_file.get(path).cloned().unwrap_or_default();
        let range_of = |descriptor: &ComponentDescriptor| TextRange::at(TextSize::new(descriptor.class_name_byte), TextSize::of(descriptor.class_name.as_str()));
        // first the classes that are where the edit leaves them, then the others are looked for: a class never takes the place
        // of another, and one whose place holds another class now (renamed away) has no link rather than a wrong one
        let mut places: Vec<Option<TextRange>> = vec![];
        for &key in &keys {
            let descriptor = &self.descriptors[key];
            let name = descriptor.class_name.clone();
            let place = relocate(previous, text, range_of(descriptor), |text, range| class_name_fits(text, range, &name) && !taken.contains(&range.start().to_u32()), "");
            if let Some(place) = place {
                taken.insert(place.start().to_u32());
            }
            places.push(place);
        }
        for (&key, place) in keys.iter().zip(places.iter_mut()) {
            if place.is_some() {
                continue;
            }
            let descriptor = &self.descriptors[key];
            let name = descriptor.class_name.clone();
            let here = moved(previous, text, range_of(descriptor));
            if text.get(..here.start().to_usize()).is_some_and(|before| before.trim_end().ends_with("class")) {
                continue;
            }
            *place = relocate(previous, text, range_of(descriptor), |text, range| class_name_fits(text, range, &name) && !taken.contains(&range.start().to_u32()), &name);
            if let Some(place) = place {
                taken.insert(place.start().to_u32());
            }
        }
        for (key, moved) in keys.into_iter().zip(places) {
            let original = self.descriptors[key].clone();
            let Some(moved) = moved else {
                // not in the text now: kept apart, the next text may have it again
                self.remove_component(key);
                match self.lost.entry(path.to_string()).or_default().iter_mut().find(|lost| lost.stub == Some(key)) {
                    Some(lost) => lost.stub = None,
                    None => self.lose(path, original, None),
                }
                continue;
            };
            self.descriptors[key].class_name_byte = moved.start().to_u32();
            if let Some(template) = self.descriptors[key].template.clone() {
                match relocate(previous, text, template.range, |text, range| quoted_name_fits(text, range, &template.t_name), &template.t_name) {
                    Some(range) => self.descriptors[key].template.as_mut().unwrap().range = range,
                    None => {
                        self.unlink_template(key, &template.t_name);
                        self.descriptors[key].template = None;
                        self.lose(path, original, Some(key));
                    }
                }
            }
            // the names of props follow the text as the template does, those that are gone are dropped
            let names = std::mem::take(&mut self.descriptors[key].prop_names);
            self.descriptors[key].prop_names = names
                .into_iter()
                .filter_map(|(name, range)| {
                    let range = relocate(previous, text, range, |text, range| text.get(usize::from(range.start())..usize::from(range.end())) == Some(name.as_str()), name.as_str())?;
                    Some((name, range))
                })
                .collect();
            // the ranges of the entries of the map move with the text as well: those that fall outside it are dropped
            let map = &mut self.descriptors[key].component_map;
            map.entries.retain_mut(|(_, range)| {
                *range = crate::core::js_last_good::moved(previous, text, *range);
                usize::from(range.end()) <= text.len()
            });
            kept.push(key);
        }
        if kept.is_empty() {
            self.by_file.remove(path);
        } else {
            self.by_file.insert(path.to_string(), kept);
        }
        self.recover(path, text, &mut taken);
    }

    fn lose(&mut self, path: &str, descriptor: ComponentDescriptor, stub: Option<ComponentKey>) {
        let lost = self.lost.entry(path.to_string()).or_default();
        lost.push(LostComponent { descriptor, stub });
        if lost.len() > MAX_LOST {
            lost.remove(0);
        }
    }

    /// The records that the text holds again (undo, or the name typed back) are given back
    fn recover(&mut self, path: &str, text: &str, taken: &mut HashSet<u32>) {
        let Some(lost) = self.lost.remove(path) else {
            return;
        };
        let mut still = vec![];
        for entry in lost {
            let LostComponent { descriptor, stub } = &entry;
            // the live record has its class, only the template is back to find
            if let Some(stub) = stub.filter(|stub| self.descriptors.contains_key(*stub)) {
                if let Some(template) = &descriptor.template
                    && self.descriptors[stub].template.is_none()
                    && let Some(range) = relocate(None, text, template.range, |text, range| quoted_name_fits(text, range, &template.t_name), &template.t_name)
                {
                    let mut template = template.clone();
                    template.range = range;
                    self.by_template.entry(template.t_name.clone()).or_default().push(stub);
                    self.descriptors[stub].template = Some(template);
                } else {
                    still.push(entry);
                }
                continue;
            }
            let name = descriptor.class_name.clone();
            let name_range = TextRange::at(TextSize::new(descriptor.class_name_byte), TextSize::of(name.as_str()));
            // the old place holds another class: no link rather than the one of another class
            let other_class = !class_name_fits(text, name_range, &name) && text.get(..name_range.start().to_usize()).is_some_and(|before| before.trim_end().ends_with("class"));
            let Some(moved) = relocate(None, text, name_range, |text, range| class_name_fits(text, range, &name) && !taken.contains(&range.start().to_u32()), if other_class { "" } else { &name })
            else {
                still.push(entry);
                continue;
            };
            taken.insert(moved.start().to_u32());
            let mut revived = descriptor.clone();
            revived.class_name_byte = moved.start().to_u32();
            let template = revived.template.take();
            let key = self.descriptors.insert(revived);
            self.by_file.entry(path.to_string()).or_default().push(key);
            if let Some(template) = template {
                match relocate(None, text, template.range, |text, range| quoted_name_fits(text, range, &template.t_name), &template.t_name) {
                    Some(range) => {
                        let mut template = template;
                        template.range = range;
                        self.by_template.entry(template.t_name.clone()).or_default().push(key);
                        self.descriptors[key].template = Some(template);
                    }
                    None => still.push(LostComponent { descriptor: descriptor.clone(), stub: Some(key) }),
                }
            }
        }
        if !still.is_empty() {
            self.lost.insert(path.to_string(), still);
        }
    }

    /// The component leaves the storage and the template map (not the map of its file)
    fn remove_component(&mut self, key: ComponentKey) {
        if let Some(descriptor) = self.descriptors.remove(key)
            && let Some(template) = descriptor.template
        {
            self.unlink_template(key, &template.t_name);
        }
    }

    fn unlink_template(&mut self, key: ComponentKey, t_name: &str) {
        if let Some(keys) = self.by_template.get_mut(t_name) {
            keys.retain(|&k| k != key);
            if keys.is_empty() {
                self.by_template.remove(t_name);
            }
        }
    }

    pub fn set_foreign_maps(&mut self, path: &str, maps: Vec<ForeignMap>) {
        if maps.is_empty() {
            self.foreign_maps.remove(path);
        } else {
            self.foreign_maps.insert(path.to_string(), maps);
        }
    }

    /// The component a file gives a map `components` to, by the entry of the map that holds `at` in `path`: the key of the entry
    pub fn foreign_entry_at(&self, session: &SessionInfo, path: &str, at: usize) -> Vec<(ComponentKey, String)> {
        let mut found = vec![];
        for foreign in self.foreign_maps.get(path).into_iter().flatten() {
            for (key, range) in &foreign.map.entries {
                if !(usize::from(range.start())..=usize::from(range.end())).contains(&at) {
                    continue;
                }
                if let Some(imported) = session.resolve(&foreign.source.specifier, path)
                    && let Some(target) = self.key_by_import(&imported, &foreign.source.kind)
                {
                    found.push((target, key.to_string()));
                }
            }
        }
        found
    }

    pub fn forget_file(&mut self, path: &str) {
        self.lost.remove(path);
        self.foreign_maps.remove(path);
        let Some(components) = self.by_file.remove(path) else {
            return;
        };
        for component_key in components {
            let Some(descriptor) = self.descriptors.remove(component_key) else {
                continue;
            };
            // Remove entry from by_template map
            if let Some(template_ref) = &descriptor.template
                && let Some(keys) = self.by_template.get_mut(&template_ref.t_name)
            {
                keys.retain(|&k| k != component_key);
                if keys.is_empty() {
                    self.by_template.remove(&template_ref.t_name);
                }
            }
        }
    }

    pub fn components(&self) -> impl Iterator<Item = &ComponentDescriptor> {
        self.descriptors.values()
    }

    pub fn components_in_file(&self, path: &str) -> impl Iterator<Item = &ComponentDescriptor> {
        self.by_file.get(path)
            .into_iter()
            .flatten()
            .map(|&key| &self.descriptors[key])
    }

    pub fn components_by_template(&self, template_name: &str) -> impl Iterator<Item = &ComponentDescriptor> {
        self.by_template.get(template_name)
            .into_iter()
            .flatten()
            .map(|&key| &self.descriptors[key])
    }
    
    // currently only called in tests
    pub fn get_component(&self, path: &str, name: &str) -> Option<&ComponentDescriptor> {
        self.key_by_file_and_name(path, name).map(|key| &self.descriptors[key])
    }
 
    // Returns first match in file
    fn key_by_file_and_name(&self, path: &str, name: &str) -> Option<ComponentKey> {
        self.by_file.get(path)?
            .iter()
            .copied()
            .find(|&key| self.descriptors[key].class_name == name)
    }

    pub fn template_refs_by_file(&self, path: &str) -> impl Iterator<Item=&JsTemplateRef> {
        self.by_file.get(path)
            .into_iter()
            .flatten()
            .filter_map(|&key| self.descriptors[key].template.as_ref())
    }

    pub fn get_super(&self, session: &SessionInfo, descriptor: &ComponentDescriptor) -> Option<&ComponentDescriptor> {
        self.super_key(descriptor, session).map(|key| &self.descriptors[key])
    }

    fn super_key(
        &self,
        descriptor: &ComponentDescriptor,
        import_resolver: &impl ImportResolver
    ) -> Option<ComponentKey> {
        let super_class = descriptor.super_class.as_ref()?;
        let path = &descriptor.file_path;
        match super_class {
            SuperClassRef::Local(name) => self.key_by_file_and_name(path, name),
            SuperClassRef::Imported(import) => {
                let imported_path = import_resolver.resolve(&import.specifier, path)?;
                self.key_by_import(&imported_path, &import.kind)
            }
        }
    }
    
    fn key_by_import(&self, path: &str, import: &JsImportKind) -> Option<ComponentKey> {
        self.by_file.get(path)?
            .iter()
            .copied()
            .find(|&key| {
                let ComponentDescriptor { class_name, export_kind, ..} = &self.descriptors[key];
                match import {
                    JsImportKind::Named(name) => *export_kind == JsExportKind::Named && class_name == name,
                    JsImportKind::Default => *export_kind == JsExportKind::Default,
                }
            })
    }


    /// The component descriptor backing `template_name`. `None` when nothing declares it.
    /// The base-most class in case of multiple classes. None if the classes are unrelated.
    pub fn component_for_template(&self, session: &SessionInfo, template_name: &str) -> Option<&ComponentDescriptor> {
        self.component_key_for_template(template_name, session)
            .map(|key| &self.descriptors[key])
    }
 
    fn component_key_for_template(
        &self,
        template_name: &str,
        import_resolver: &impl ImportResolver,
    ) -> Option<ComponentKey> {
        let candidates = self.by_template.get(template_name)?;
        candidates.iter().copied().find(|&candidate| {
            candidates.iter().all(|&other| {
                other == candidate || self.is_ancestor(candidate, other, import_resolver)
            })
        })
    }
 
    /// Whether `ancestor` appears on `descendant`'s superclass chain.
    /// `false` when the chain runs out or loops back on itself (cycle-guarded by `seen`).
    fn is_ancestor(
        &self,
        ancestor: ComponentKey,
        descendant: ComponentKey,
        import_resolver: &impl ImportResolver,
    ) -> bool {
        let mut current = descendant;
        let mut seen = HashSet::default();
        while seen.insert(current) {
            let Some(sup) = self.super_key(&self.descriptors[current], import_resolver) else {
                return false;
            };
            if sup == ancestor {
                return true;
            }
            current = sup;
        }
        false // cycle
    }
    
    /// Every component of the index.
    pub fn iter_components(&self) -> impl Iterator<Item = &ComponentDescriptor> {
        self.descriptors.values()
    }

    /// The component whose own template is `template_name` (see [`Self::component_for_template`]), as a key.
    pub fn key_for_template(&self, session: &SessionInfo, template_name: &str) -> Option<ComponentKey> {
        self.component_key_for_template(template_name, session)
    }

    /// The components that hold `template_name` as a string of a static field (`static rowsTemplate = "m.Rows"`).
    pub fn keys_with_static_template(&self, template_name: &str) -> Vec<ComponentKey> {
        self.descriptors.iter().filter(|(_, descriptor)| descriptor.static_templates.iter().any(|name| name == template_name)).map(|(key, _)| key).collect()
    }

    /// Of `keys`, the one that is the ancestor of all the others (or the only one); `None` when no one is, the components are unrelated.
    pub fn common_base(&self, session: &SessionInfo, keys: &[ComponentKey]) -> Option<ComponentKey> {
        keys.iter().copied().find(|&candidate| keys.iter().all(|&other| other == candidate || self.is_ancestor(candidate, other, session)))
    }

    pub fn descriptor(&self, key: ComponentKey) -> Option<&ComponentDescriptor> {
        self.descriptors.get(key)
    }

    /// The subclasses of the components in `file_paths`
    pub fn subclasses_of_files(&self, session: &SessionInfo, file_paths: &[String]) -> Vec<&ComponentDescriptor> {
        let subclasses = self.subclass_keys_of_files(file_paths, session);
        subclasses.into_iter().map(|key| &self.descriptors[key]).collect()
    }
    
    fn subclass_keys_of_files(
        &self,
        file_paths: &[String],
        import_resolver: &impl ImportResolver
    ) -> Vec<ComponentKey> {
        let anchor_classes: Vec<_> = file_paths
            .iter()
            .filter_map(|path| self.by_file.get(path))
            .flatten()
            .copied()
            .collect();
        if anchor_classes.is_empty() {
            return vec![];
        }
        let super_of = self.build_super_of(import_resolver);
        Self::collect_subclasses(&super_of, &anchor_classes)
    }
 
    /// `class -> super_class` over every known component — the edge set of the component inheritance graph.
    fn build_super_of(&self, import_resolver: &impl ImportResolver) -> HashMap<ComponentKey, ComponentKey> {
        self.descriptors.iter()
            .filter_map(|(key, descriptor)|
                self.super_key(descriptor, import_resolver).map(|parent| (key, parent))
            )
            .collect()
    }

    /// Transitive subclasses of `roots` given a `class -> superclass` edge map. Excludes the roots
    /// themselves and is robust against cycles (each class is added at most once).
    fn collect_subclasses(super_of: &HashMap<ComponentKey, ComponentKey>, roots: &[ComponentKey]) -> Vec<ComponentKey> {
        let root_set: HashSet<ComponentKey> = roots.iter().copied().collect();
        let mut result = vec![];
        let mut frontier: HashSet<ComponentKey> = root_set.clone();
        while !frontier.is_empty() {
            let mut next: HashSet<_> = HashSet::default();
            for (child, parent) in super_of {
                if frontier.contains(parent)
                    && !root_set.contains(child)
                    && !result.iter().any(|r| r == child)
                    && !next.contains(child)
                {
                    next.insert(*child);
                }
            }
            result.extend(next.iter().copied());
            frontier = next;
        }
        result
    }
    
}

#[cfg(test)]
mod tests {
    use ruff_text_size::TextRange;
    use crate::core::js_arch_builder::{ImportSource, JsExportKind, JsTemplateRef};
    use super::*;

    /// Resolves the `./{Class}` specifiers built by [`desc`] back to `{Class}.js`.
    struct TestResolver;

    impl ImportResolver for TestResolver {
        fn resolve(&self, specifier: &str, _importer: &str) -> Option<String> {
            Some(format!("{}.js", specifier.trim_start_matches("./")))
        }
    }

    fn desc(
        file_path: &str,
        class: &str,
        super_class: Option<&str>,
        template: Option<&str>,
    ) -> ComponentDescriptor {
        ComponentDescriptor {
            class_name: class.to_string(),
            file_path: file_path.to_string(),
            class_name_byte: 0,
            super_class: super_class.map(|name| SuperClassRef::Imported(ImportSource {
                specifier: format!("./{name}"),
                kind: JsImportKind::Named(name.to_string()),
            })),
            export_kind: JsExportKind::Named,
            template: template.map(|t_name| JsTemplateRef {
                range: TextRange::default(),
                t_name: t_name.to_string(),
            }),
            prop_names: vec![],
            static_templates: vec![],
            component_map: Default::default(),
        }
    }

    /// One class per file (`{class}.js`), indexed in the order given — the build order.
    fn indexed(entries: &[(&str, Option<&str>, Option<&str>)]) -> ComponentMgr {
        let mut result = ComponentMgr::default();
        for &(class, super_class, template) in entries {
            let path = format!("{class}.js");
            result.index_file(&path, vec![desc(&path, class, super_class, template)]);
        }
        result
    }

    #[test]
    fn a_default_import_super_resolves_to_the_default_export() {
        let mut default_export = desc("base.js", "Base", None, None);
        default_export.export_kind = JsExportKind::Default;

        let mut mgr = ComponentMgr::default();
        // the named class is indexed first: the pick must be by export kind, not by position
        mgr.index_file("base.js", vec![desc("base.js", "Helper", None, None), default_export]);
        mgr.index_file("plain.js", vec![desc("plain.js", "Plain", None, None)]);

        let leaf = default_import_desc("leaf.js", "Leaf", "./base");
        assert_eq!(super_name(&mgr, &leaf).as_deref(), Some("Base"));

        // `plain.js` declares no default export
        let stray = default_import_desc("stray.js", "Stray", "./plain");
        assert_eq!(super_name(&mgr, &stray), None);

        let missing = default_import_desc("missing.js", "Missing", "./nowhere");
        assert_eq!(super_name(&mgr, &missing), None);
    }

    #[test]
    fn a_named_import_super_needs_a_matching_named_export() {
        let mut mgr = ComponentMgr::default();
        mgr.index_file("Ok.js", vec![desc("Ok.js", "Ok", None, None)]);

        let mut not_exported = desc("Hidden.js", "Hidden", None, None);
        not_exported.export_kind = JsExportKind::None;
        mgr.index_file("Hidden.js", vec![not_exported]);

        let mut default_only = desc("Other.js", "Other", None, None);
        default_only.export_kind = JsExportKind::Default;
        mgr.index_file("Other.js", vec![default_only]);

        let named_import_of = |class: &str| super_name(&mgr, &desc("leaf.js", "Leaf", Some(class), None));
        assert_eq!(named_import_of("Ok").as_deref(), Some("Ok"));
        assert_eq!(named_import_of("Hidden"), None);
        // `import { Other }` does not reach a default export
        assert_eq!(named_import_of("Other"), None);
    }

    #[test]
    fn a_named_import_super_picks_the_file_not_the_name() {
        // Two files declare `Base`: only the specifier tells them apart.
        let mut mgr = ComponentMgr::default();
        mgr.index_file("a.js", vec![desc("a.js", "Base", None, None)]);
        mgr.index_file("b.js", vec![desc("b.js", "Base", None, None)]);

        let from_b = named_import_desc("leaf.js", "Leaf", "./b", "Base");
        assert_eq!(super_file(&mgr, &from_b).as_deref(), Some("b.js"));

        let from_a = named_import_desc("leaf.js", "Leaf", "./a", "Base");
        assert_eq!(super_file(&mgr, &from_a).as_deref(), Some("a.js"));

        // The name is matched in the resolved file only, never across the index.
        let elsewhere = named_import_desc("leaf.js", "Leaf", "./c", "Base");
        assert_eq!(super_file(&mgr, &elsewhere), None);
    }

    #[test]
    fn a_local_super_resolves_inside_its_own_file() {
        let mut mgr = ComponentMgr::default();
        mgr.index_file("dialog.js", vec![
            desc("dialog.js", "Base", None, None),
            local_super_desc("dialog.js", "Leaf", "Base", None),
        ]);
        // A class of the same name in another file must not win.
        mgr.index_file("other.js", vec![desc("other.js", "Base", None, None)]);

        let leaf = mgr.get_component("dialog.js", "Leaf").expect("Leaf should be indexed");
        assert_eq!(super_file(&mgr, leaf).as_deref(), Some("dialog.js"));

        // `extends Component` when no class in the file declares it: a global, or a typo.
        let stray = local_super_desc("dialog.js", "Stray", "Component", None);
        assert_eq!(super_name(&mgr, &stray), None);
    }

    #[test]
    fn component_for_template_walks_a_same_file_super_chain() {
        let mut mgr = ComponentMgr::default();
        mgr.index_file("dialog.js", vec![
            local_super_desc("dialog.js", "Leaf", "Base", Some("mod.T")),
            desc("dialog.js", "Base", None, Some("mod.T")),
        ]);
        assert_eq!(base_of(&mgr, "mod.T"), Some("Base"));
    }

    #[test]
    fn is_ancestor_walks_the_super_chain() {
        // Base <- Middle <- Leaf, plus an Orphan whose superclass is not indexed.
        let mgr = indexed(&[
            ("Base", None, None),
            ("Middle", Some("Base"), None),
            ("Leaf", Some("Middle"), None),
            ("Orphan", Some("NotIndexed"), None),
        ]);
        let k = |class: &str| key(&mgr, class);
        assert!(mgr.is_ancestor(k("Base"), k("Leaf"), &TestResolver)); // transitive
        assert!(mgr.is_ancestor(k("Middle"), k("Leaf"), &TestResolver)); // direct
        assert!(!mgr.is_ancestor(k("Leaf"), k("Base"), &TestResolver)); // wrong direction
        assert!(!mgr.is_ancestor(k("Leaf"), k("Leaf"), &TestResolver)); // not its own ancestor
        assert!(!mgr.is_ancestor(k("Base"), k("Orphan"), &TestResolver)); // unresolvable super
    }

    #[test]
    fn is_ancestor_survives_a_cyclic_chain() {
        // A extends B extends A — must terminate, not loop forever.
        let mgr = indexed(&[("A", Some("B"), None), ("B", Some("A"), None), ("Other", None, None)]);
        let k = |class: &str| key(&mgr, class);
        assert!(mgr.is_ancestor(k("B"), k("A"), &TestResolver));
        assert!(!mgr.is_ancestor(k("Other"), k("A"), &TestResolver));
    }

    #[test]
    fn subclasses_of_files_walks_transitively_and_excludes_the_roots() {
        // A <- B <- C, A <- D, plus an unrelated E <- F.
        let mgr = indexed(&[
            ("A", None, None),
            ("B", Some("A"), None),
            ("C", Some("B"), None),
            ("D", Some("A"), None),
            ("E", None, None),
            ("F", Some("E"), None),
        ]);
        assert_eq!(subclass_names(&mgr, &["A.js"]), ["B", "C", "D"]);
        assert!(subclass_names(&mgr, &["C.js"]).is_empty()); // a leaf has none
    }

    #[test]
    fn subclasses_of_files_unions_every_root_file() {
        let mgr = indexed(&[
            ("A", None, None),
            ("B", Some("A"), None),
            ("E", None, None),
            ("F", Some("E"), None),
        ]);
        assert_eq!(subclass_names(&mgr, &["A.js", "E.js"]), ["B", "F"]);
    }

    #[test]
    fn subclasses_of_files_survives_a_cycle() {
        let mgr = indexed(&[("X", Some("Y"), None), ("Y", Some("X"), None)]);
        assert_eq!(subclass_names(&mgr, &["X.js"]), ["Y"]);
    }

    #[test]
    fn subclasses_of_files_is_empty_when_the_files_declare_no_component() {
        let mgr = indexed(&[("A", None, None), ("B", Some("A"), None)]);
        assert!(subclass_names(&mgr, &["nothing.js"]).is_empty());
    }

    #[test]
    fn component_for_template_keeps_the_base_whatever_the_build_order() {
        // Base <- Middle <- Leaf, with Base and Leaf declaring the template and Middle declaring
        // nothing: the super-chain walk has to reach outside the declaring set to find the base.
        let entries: [(&str, Option<&str>, Option<&str>); 3] = [
            ("Base", None, Some("mod.T")),
            ("Middle", Some("Base"), None),
            ("Leaf", Some("Middle"), Some("mod.T")),
        ];
        let forward = indexed(&entries);
        assert_eq!(base_of(&forward, "mod.T"), Some("Base"));

        let mut reversed = entries;
        reversed.reverse();
        assert_eq!(base_of(&indexed(&reversed), "mod.T"), Some("Base"));
    }

    #[test]
    fn component_for_template_refuses_to_guess_between_unrelated_classes() {
        let entries: [(&str, Option<&str>, Option<&str>); 2] =
            [("Other", None, Some("mod.T")), ("Base", None, Some("mod.T"))];
        assert_eq!(base_of(&indexed(&entries), "mod.T"), None);

        let mut reversed = entries;
        reversed.reverse();
        assert_eq!(base_of(&indexed(&reversed), "mod.T"), None);
    }

    #[test]
    fn component_for_template_refuses_to_guess_between_siblings() {
        // web_studio's AvatarHook/ButtonHook: a shared base is no reason to prefer either.
        let mgr = indexed(&[
            ("Base", None, None),
            ("Avatar", Some("Base"), Some("mod.T")),
            ("Button", Some("Base"), Some("mod.T")),
        ]);
        assert_eq!(base_of(&mgr, "mod.T"), None);
    }

    #[test]
    fn component_for_template_handles_the_ordinary_and_degenerate_cases() {
        let mgr = indexed(&[("Base", None, None), ("Leaf", Some("Base"), Some("mod.T"))]);
        assert_eq!(base_of(&mgr, "mod.T"), Some("Leaf"));
        assert_eq!(base_of(&mgr, "mod.Unknown"), None);
    }

    #[test]
    fn forgetting_a_file_drops_its_classes_from_every_lookup() {
        let mut mgr = indexed(&[("Base", None, Some("mod.T")), ("Leaf", Some("Base"), Some("mod.T"))]);
        mgr.forget_file("Leaf.js");

        assert!(mgr.get_component("Leaf.js", "Leaf").is_none());
        assert_eq!(mgr.components_in_file("Leaf.js").count(), 0);
        assert_eq!(mgr.components().count(), 1);
        // A dead key still sitting in `by_template` must not be a candidate.
        assert_eq!(base_of(&mgr, "mod.T"), Some("Base"));

        mgr.forget_file("Base.js");
        assert_eq!(base_of(&mgr, "mod.T"), None);
    }

    #[test]
    fn reindexing_a_file_drops_its_old_class_names() {
        // The rename-while-typing case: a half-typed name must not outlive the next build.
        let mut mgr = ComponentMgr::default();
        mgr.index_file("widget.js", vec![desc("widget.js", "MyWidget", None, Some("mod.T"))]);
        mgr.index_file("widget.js", vec![desc("widget.js", "MyPanel", None, Some("mod.T"))]);

        assert!(mgr.get_component("widget.js", "MyWidget").is_none());
        assert_eq!(mgr.components().count(), 1);
        assert_eq!(base_of(&mgr, "mod.T"), Some("MyPanel"));
    }

    #[test]
    fn reindexing_a_file_with_no_class_clears_it() {
        // The class is deleted: the file still parses, it just declares nothing any more.
        let mut mgr = ComponentMgr::default();
        mgr.index_file("widget.js", vec![desc("widget.js", "MyWidget", None, Some("mod.T"))]);
        mgr.index_file("widget.js", vec![]);

        assert!(mgr.get_component("widget.js", "MyWidget").is_none());
        assert_eq!(mgr.components_in_file("widget.js").count(), 0);
        assert_eq!(mgr.components().count(), 0);
        assert_eq!(base_of(&mgr, "mod.T"), None);
    }

    #[test]
    fn two_files_declaring_the_same_class_name_both_survive() {
        let mut mgr = ComponentMgr::default();
        mgr.index_file("b.js", vec![desc("b.js", "SearchBar", None, None)]);
        mgr.index_file("a.js", vec![desc("a.js", "SearchBar", None, None)]);

        assert_eq!(mgr.components().count(), 2);
        assert!(mgr.get_component("a.js", "SearchBar").is_some());
        assert!(mgr.get_component("b.js", "SearchBar").is_some());

        // Forgetting one file leaves the other file's class of the same name alone.
        mgr.forget_file("a.js");
        assert!(mgr.get_component("a.js", "SearchBar").is_none());
        assert!(mgr.get_component("b.js", "SearchBar").is_some());
    }

    #[test]
    fn every_indexed_key_stays_live_through_the_file_lifecycle() {
        let mut mgr = ComponentMgr::default();
        assert_keys_are_live(&mgr);

        // Two classes in one file, and a template shared with a second file.
        mgr.index_file("widget.js", vec![
            desc("widget.js", "Base", None, Some("mod.T")),
            local_super_desc("widget.js", "Leaf", "Base", Some("mod.T")),
        ]);
        mgr.index_file("other.js", vec![desc("other.js", "Other", None, Some("mod.T"))]);
        assert_keys_are_live(&mgr);

        mgr.index_file("widget.js", vec![desc("widget.js", "Renamed", None, Some("mod.T"))]);
        assert_keys_are_live(&mgr);

        mgr.index_file("widget.js", vec![]);
        assert_keys_are_live(&mgr);

        mgr.forget_file("other.js");
        assert_keys_are_live(&mgr);

        mgr.forget_file("other.js");
        mgr.forget_file("never_indexed.js");
        assert_keys_are_live(&mgr);

        // Consistent is not enough: nothing may be left behind at all.
        assert_eq!(mgr.components().count(), 0);
        assert!(mgr.by_file.is_empty() && mgr.by_template.is_empty());
    }

    /// The two halves of what makes `descriptors[key]` panic-free: no accessory map may name a
    /// dead key, and no descriptor may outlive the `by_file` entry that owns it.
    fn assert_keys_are_live(mgr: &ComponentMgr) {
        let by_file_keys: Vec<ComponentKey> = mgr.by_file.values().flatten().copied().collect();
        for key in by_file_keys.iter().copied().chain(mgr.by_template.values().flatten().copied()) {
            assert!(mgr.descriptors.contains_key(key), "dangling key {key:?}");
        }
        assert_eq!(by_file_keys.len(), mgr.descriptors.len(), "a descriptor outlived its by_file entry");
        assert!(mgr.by_file.values().all(|keys| !keys.is_empty()), "empty by_file entry");
        assert!(mgr.by_template.values().all(|keys| !keys.is_empty()), "empty by_template entry");
    }

    fn base_of<'a>(mgr: &'a ComponentMgr, template_name: &str) -> Option<&'a str> {
        mgr.component_key_for_template(template_name, &TestResolver)
            .map(|key| mgr.descriptors[key].class_name.as_str())
    }

    fn default_import_desc(file_path: &str, class: &str, specifier: &str) -> ComponentDescriptor {
        let mut result = desc(file_path, class, None, None);
        result.super_class = Some(SuperClassRef::Imported(ImportSource {
            specifier: specifier.to_string(),
            kind: JsImportKind::Default,
        }));
        result
    }

    fn named_import_desc(file_path: &str, class: &str, specifier: &str, imported: &str) -> ComponentDescriptor {
        let mut result = desc(file_path, class, None, None);
        result.super_class = Some(SuperClassRef::Imported(ImportSource {
            specifier: specifier.to_string(),
            kind: JsImportKind::Named(imported.to_string()),
        }));
        result
    }

    fn local_super_desc(file_path: &str, class: &str, super_class: &str, template: Option<&str>) -> ComponentDescriptor {
        let mut result = desc(file_path, class, None, template);
        result.super_class = Some(SuperClassRef::Local(super_class.to_string()));
        result
    }

    fn super_of<'a>(mgr: &'a ComponentMgr, descriptor: &ComponentDescriptor) -> Option<&'a ComponentDescriptor> {
        mgr.super_key(descriptor, &TestResolver).map(|key| &mgr.descriptors[key])
    }

    fn super_name(mgr: &ComponentMgr, descriptor: &ComponentDescriptor) -> Option<String> {
        super_of(mgr, descriptor).map(|descriptor| descriptor.class_name.clone())
    }

    fn super_file(mgr: &ComponentMgr, descriptor: &ComponentDescriptor) -> Option<String> {
        super_of(mgr, descriptor).map(|descriptor| descriptor.file_path.clone())
    }

    fn key(mgr: &ComponentMgr, class: &str) -> ComponentKey {
        mgr.key_by_file_and_name(&format!("{class}.js"), class)
            .unwrap_or_else(|| panic!("{class} should be indexed"))
    }

    fn subclass_names(mgr: &ComponentMgr, file_paths: &[&str]) -> Vec<String> {
        let file_paths: Vec<String> = file_paths.iter().map(|p| p.to_string()).collect();
        let mut names: Vec<String> = mgr
            .subclass_keys_of_files(&file_paths, &TestResolver)
            .into_iter()
            .map(|key| mgr.descriptors[key].class_name.clone())
            .collect();
        names.sort();
        names
    }

    const JS: &str = "class Greeting extends Component {\n  static template = \"m.Greeting\";\n  setup() {}\n}\nclass Other extends Component {\n  static template = 'm.Other';\n}\n";

    fn kept_in_file() -> ComponentMgr {
        let at = |needle: &str| JS.find(needle).unwrap() as u32;
        let mut greeting = desc("a.js", "Greeting", None, Some("m.Greeting"));
        greeting.class_name_byte = at("Greeting");
        greeting.template.as_mut().unwrap().range = TextRange::at(at("m.Greeting").into(), 10u32.into());
        let mut other = desc("a.js", "Other", None, Some("m.Other"));
        other.class_name_byte = at("Other");
        other.template.as_mut().unwrap().range = TextRange::at(at("m.Other").into(), 7u32.into());
        let mut mgr = ComponentMgr::default();
        mgr.index_file("a.js", vec![greeting, other]);
        mgr
    }

    fn places(mgr: &ComponentMgr, text: &str) -> Vec<(String, String, String)> {
        mgr.components_in_file("a.js")
            .map(|c| {
                let name = &text[c.class_name_byte as usize..][..c.class_name.len()];
                let template = c.template.as_ref().map(|t| text[t.range.start().to_usize()..t.range.end().to_usize()].to_string()).unwrap_or_default();
                (c.class_name.clone(), name.to_string(), template)
            })
            .collect()
    }

    #[test]
    fn a_file_that_does_not_parse_keeps_its_components_moved_with_the_text() {
        let mut mgr = kept_in_file();
        // a line with non-ASCII text above, and a broken method
        let broken = format!("// Привіт 日本語 😀\n{}", JS.replace("setup() {}", "setup() { this."));
        mgr.keep_file("a.js", Some(JS), &broken);
        assert_eq!(places(&mgr, &broken), [
            ("Greeting".to_string(), "Greeting".to_string(), "m.Greeting".to_string()),
            ("Other".to_string(), "Other".to_string(), "m.Other".to_string()),
        ]);
        assert_eq!(mgr.components_by_template("m.Other").count(), 1);
        // the same without the previous text (evicted): the needle is searched
        let mut mgr = kept_in_file();
        mgr.keep_file("a.js", None, &broken);
        assert_eq!(places(&mgr, &broken).len(), 2);
        assert!(places(&mgr, &broken).iter().all(|(name, at, template)| name == at && template.starts_with("m.")));
    }

    #[test]
    fn a_class_or_a_template_string_that_is_gone_is_dropped() {
        let mut mgr = kept_in_file();
        // the class `Other` is renamed, the template string of `Greeting` is changed
        let broken = JS.replace("class Other", "class Another").replace("\"m.Greeting\"", "\"m.Greetin\"");
        mgr.keep_file("a.js", Some(JS), &broken);
        let left: Vec<_> = mgr.components_in_file("a.js").map(|c| (c.class_name.clone(), c.template.is_some())).collect();
        assert_eq!(left, [("Greeting".to_string(), false)]);
        assert_eq!(mgr.components_by_template("m.Greeting").count(), 0);
        assert_eq!(mgr.components_by_template("m.Other").count(), 0);
        // nothing left: the file is not listed
        mgr.keep_file("a.js", Some(&broken), "");
        assert_eq!(mgr.components_in_file("a.js").count(), 0);
    }
}
