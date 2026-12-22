use crate::core::symbols::symbol_keys::{SymbolKey, VariableKey};
use crate::oyarn;
use crate::{
    constants::OYarn, core::symbols::storage::SymbolTable, weak_collections::WeakSet,
};
use crate::utils::HashMap;

/// section index → [variable keys] (Strong keys stored here)
type SectionSymbols = HashMap<u32, Vec<VariableKey>>;
/// name → section symbols
type NamedSectionSymbols = HashMap<OYarn, SectionSymbols>;
/// target/host → named section symbols
type DeclsByTarget = HashMap<SymbolKey, NamedSectionSymbols>;
/// name → set of owners
type OwnersBySymbolName = HashMap<OYarn, WeakSet<SymbolKey>>;

///   - `owners_by_target[target][name] → WeakSet<owner keys>`
///   - `symbols_by_owner[owner][target][name][section] → Vec<variable keys>`
#[derive(Debug, Clone)]
pub struct ExtSymbolStore {
    /// target → name → owners
    owners_by_target: HashMap<SymbolKey, OwnersBySymbolName>,
    /// owner → target → name → section → [variable keys]
    /// They are all injected by the ARCH_EVAL of the owner, not ARCH, as we need the evaluation of the target
    symbols_by_owner: HashMap<SymbolKey, DeclsByTarget>,
    /// owner → (target, name, variable) of the symbols it injected before it was reset. They are not found
    /// any more, but they are kept until the owner is reset again: when its ARCH_EVAL injects the same symbol
    /// again, at the same place, it takes the same key (`take_retired`), so that what references the symbol
    /// and is not built again (a file out of the workspace keeps no dependency) still finds it.
    retired: HashMap<SymbolKey, Vec<(SymbolKey, OYarn, VariableKey)>>,
    /// Counts the changes of the symbols injected into anything but a class: those a search by tree finds
    /// (`SymbolTable::get_sub_symbol`). What was found by tree before the last change may miss a symbol or hold
    /// one that is not found any more (`SyncOdoo::tree_symbols`).
    tree_changes: u64,
}

impl ExtSymbolStore {
    pub fn new() -> Self {
        Self {
            owners_by_target: HashMap::default(),
            symbols_by_owner: HashMap::default(),
            retired: HashMap::default(),
            tree_changes: 0,
        }
    }

    /// See `tree_changes`.
    pub fn tree_changes(&self) -> u64 {
        self.tree_changes
    }

    pub fn add(&mut self, target: SymbolKey, owner: SymbolKey, name: &str, section: u32, variable: VariableKey) {
        let name = oyarn!("{}", name);
        if !matches!(target, SymbolKey::Class(_)) {
            self.tree_changes += 1;
        }
        self.owners_by_target
            .entry(target).or_default()
            .entry(name.clone()).or_default()
            .insert(owner);

        self.symbols_by_owner
            .entry(owner).or_default()
            .entry(target).or_default()
            .entry(name).or_default()
            .entry(section).or_default()
            .push(variable);
    }

    /// Unregister the symbols injected by `owner`, and returns them (strong keys), for later
    /// removal from the symbol table
    /// Do not call directly, rather use symbolTable.remove_ext_symbols(owner)
    pub(super) fn remove_owned(&mut self, owner: SymbolKey) -> Vec<VariableKey> {
        let mut removed = vec![];
        if let Some(decls) = self.symbols_by_owner.remove(&owner) {
            for named in decls.into_values() {
                for sections in named.into_values() {
                    removed.extend(sections.into_values().flatten());
                }
            }
        }
        // owner in owners_by_target handled by the weakset
        removed
    }

    /// Unregister the symbols injected by `owner`, which is evaluated again, and keep them aside (see
    /// `retired`). Returns those kept aside by the previous reset that were not injected again, for removal
    /// from the symbol table.
    pub(super) fn retire_owned(&mut self, owner: SymbolKey) -> Vec<VariableKey> {
        let dropped = self.retired.remove(&owner).unwrap_or_default().into_iter().map(|(_, _, variable)| variable).collect();
        let mut retired = vec![];
        if let Some(decls) = self.symbols_by_owner.remove(&owner) {
            for (target, named) in decls {
                for (name, sections) in named {
                    retired.extend(sections.into_values().flatten().map(|variable| (target, name.clone(), variable)));
                }
            }
        }
        if !retired.is_empty() {
            if retired.iter().any(|(target, _, _)| !matches!(target, SymbolKey::Class(_))) {
                self.tree_changes += 1;
            }
            self.retired.insert(owner, retired);
        }
        dropped
    }

    /// `owner`, a function, is removed with the content of its file, that is built again: what it injected, and what
    /// it kept aside, is kept aside by `heir`, the file. The function of the new content that injects the same symbol
    /// at the same place takes it (`SymbolTable::add_new_ext_symbol`), with its key. Returns the symbols moved.
    pub(super) fn hand_over(&mut self, owner: SymbolKey, heir: SymbolKey) -> Vec<VariableKey> {
        let mut moved = self.retired.remove(&owner).unwrap_or_default();
        if let Some(decls) = self.symbols_by_owner.remove(&owner) {
            for (target, named) in decls {
                if !matches!(target, SymbolKey::Class(_)) {
                    self.tree_changes += 1;
                }
                for (name, sections) in named {
                    moved.extend(sections.into_values().flatten().map(|variable| (target, name.clone(), variable)));
                }
            }
        }
        let variables = moved.iter().map(|(_, _, variable)| *variable).collect();
        if !moved.is_empty() {
            self.retired.entry(heir).or_default().extend(moved);
        }
        variables
    }

    /// The symbols `name` that `owner` injected into `target` before it was reset, taken out of those kept aside.
    pub(super) fn take_retired(&mut self, owner: SymbolKey, target: SymbolKey, name: &str) -> Vec<VariableKey> {
        let Some(retired) = self.retired.get_mut(&owner) else {
            return vec![];
        };
        let mut taken = vec![];
        retired.retain(|(of, named, variable)| {
            let matches = *of == target && named.as_str() == name;
            if matches {
                taken.push(*variable);
            }
            !matches
        });
        if retired.is_empty() {
            self.retired.remove(&owner);
        }
        taken
    }

    /// Put back a symbol taken with `take_retired` that is not the one injected.
    pub(super) fn retire(&mut self, owner: SymbolKey, target: SymbolKey, name: &str, variable: VariableKey) {
        self.retired.entry(owner).or_default().push((target, oyarn!("{}", name), variable));
    }

    /// Considers that the giving key will be deleted, so remove everything related to it (owner or target)
    /// Returns the variable keys (strong keys) removed in the process, for
    /// later removal from the symbol table
    /// Do not call directly, rather use symbolTable.remove_ext_symbols(key)
    pub(super) fn remove(&mut self, key: SymbolKey) -> Vec<VariableKey> {
        // key as owner
        let mut orphaned = self.remove_owned(key);
        if !self.retired.is_empty() {
            orphaned.extend(self.retired.remove(&key).unwrap_or_default().into_iter().map(|(_, _, variable)| variable));
            // key as target of symbols kept aside
            for retired in self.retired.values_mut() {
                retired.retain(|(target, _, variable)| {
                    if *target == key {
                        orphaned.push(*variable);
                    }
                    *target != key
                });
            }
            self.retired.retain(|_, retired| !retired.is_empty());
        }

        // key as target: only the owners listed for it in owners_by_target have it in symbols_by_owner
        if let Some(owners_by_name) = self.owners_by_target.remove(&key) {
            for owner in owners_by_name.into_values().flat_map(WeakSet::into_keys) {
                if let Some(named) = self.symbols_by_owner.get_mut(&owner).and_then(|decl| decl.remove(&key)) {
                    for sections in named.into_values() {
                        orphaned.extend(sections.into_values().flatten());
                    }
                }
            }
        }
        orphaned
    }

    // Gets the symbol (`name`) injected by `owner` into `target`
    pub fn get(&self, owner: SymbolKey, target: SymbolKey, name: &str) -> Vec<VariableKey> {
        let Some(decl_ext_symbols ) = self.symbols_by_owner.get(&owner) else {
            return vec![];
        };
        let mut result = vec![];
        if let Some(object_decl_symbols) = decl_ext_symbols.get(&target)
            && let Some(symbols) = object_decl_symbols.get(name) {
                for end_symbols in symbols.values() {
                    // External attributes are visible regardless of where they are assigned.
                    result.extend(end_symbols);
                }
            }
        result
    }
}

impl SymbolTable {

    /// See `ExtSymbolStore::tree_changes`.
    pub fn ext_symbol_tree_changes(&self) -> u64 {
        self.ext_symbols.tree_changes()
    }

    pub fn get_ext_symbol(&self, target: SymbolKey, name: &str) -> Vec<VariableKey> {
        self.get_ext_symbol_of(target, name, |_| true)
    }

    /// The ext symbols `name` injected into `target` by the owners `keep` accepts, one per place, in source order: by
    /// the path of the file that injects them, then by the position of the name. The store keeps them in hash order, which
    /// changes with the keys the symbols were given; hover, completion, the order of definitions and the first
    /// symbol a lookup keeps (`get_member_symbol` with `all` false) follow the order returned here.
    pub fn get_ext_symbol_of(&self, target: SymbolKey, name: &str, keep: impl Fn(SymbolKey) -> bool) -> Vec<VariableKey> {
        let Some(ext_symbols) = self.ext_symbols.owners_by_target.get(&target) else {
            return vec![];
        };

        let mut result = vec![];
        if let Some(owners) = ext_symbols.get(name) {
            for owner in owners.iter_valid(self) {
                if keep(owner) {
                    result.extend(self.ext_symbols.get(owner, target, name));
                }
            }
        }
        self.canonical_ext_symbols(&mut result);
        result
    }

    /// Puts ext symbols in source order (by the path of their file, then by the start of their name) and keeps
    /// one variable per place. A file opened out of the workspace is built again under the entry of each file that
    /// imports it, so the same injection can come from several File symbols of one path. Among variables at the
    /// same place, the one of a non-external file is kept, so the file's own entry wins over a copy; a copy is kept
    /// only when it is the sole source.
    fn canonical_ext_symbols(&self, symbols: &mut Vec<VariableKey>) {
        if symbols.len() < 2 {
            return;
        }
        symbols.sort_by_cached_key(|&variable| {
            let file = self.get_file(variable.into());
            let path = file.map(|file| self.file_path(file)).unwrap_or("");
            let is_external = file.is_some_and(|file| self.is_external(file.into()));
            (path, self[variable].range.start(), is_external)
        });
        symbols.dedup_by_key(|&mut variable| {
            let path = self.get_file(variable.into()).map(|file| self.file_path(file)).unwrap_or("");
            (path, self[variable].range.start())
        });
    }

    /// What the ext symbol `variable` is injected into. `None` for a variable of its own scope.
    pub fn ext_symbol_target(&self, variable: VariableKey) -> Option<SymbolKey> {
        let owner = SymbolKey::from(self[variable].parent());
        let name = &self[variable].name;
        self.ext_symbols.symbols_by_owner.get(&owner)?.iter()
            .find(|(_, named)| named.get(name).is_some_and(|sections| sections.values().flatten().any(|&symbol| symbol == variable)))
            .map(|(&target, _)| target)
    }

    /// Returns all the ext symbols injected into `target` whose name starts with `name_prefix`, grouped by name
    pub fn get_all_ext_symbols(&self, target: SymbolKey, name_prefix: &str) -> HashMap<OYarn, Vec<VariableKey>> {
        let mut result: HashMap<OYarn, Vec<VariableKey>> = HashMap::default();
        let Some(ext_symbols) = self.ext_symbols.owners_by_target.get(&target) else {
            return result;
        };
        for (name, owners) in ext_symbols.iter() {
            if !name.starts_with(name_prefix) {
                continue;
            }
            let mut symbols: Vec<VariableKey> = owners.iter_valid(self)
                .flat_map(|owner| self.ext_symbols.get(owner, target, name))
                .collect();
            self.canonical_ext_symbols(&mut symbols);
            if !symbols.is_empty() {
                result.entry(name.clone()).or_default().extend(symbols);
            }
        }
        result
    }

}
