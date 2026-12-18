//! The files that were checked against what the JS files say of their components (G-5), so that a change of a JS file checks
//! again the templates that read it, and no other. A file is checked again when the stamp of something it read changed: the
//! props and components of a file, its words, the patches, the classes that own a template.

use crate::core::js_components::Dep;
use crate::core::symbols::symbol_keys::SymbolKey;
use crate::threads::SessionInfo;
use crate::utils::HashMap;

#[derive(Debug, Clone)]
struct Use {
    stamp: u64,
    users: crate::weak_collections::WeakSet<SymbolKey>,
}

#[derive(Debug, Clone, Default)]
pub struct ComponentUsers {
    /// `(generation of the components, generation of the patches)` at the last check
    seen: (u64, u64),
    uses: HashMap<Dep, Use>,
}

impl ComponentUsers {
    /// `user` was checked with what `deps` stood for
    pub fn note(&mut self, session: &SessionInfo, deps: Vec<Dep>, user: SymbolKey) {
        for dep in deps {
            if let Some(entry) = self.uses.get_mut(&dep) {
                entry.users.insert(user);
                continue;
            }
            // a stamp that changed since the last check stays: the change is found at the next one
            let stamp = session.sync_odoo.js_components.stamp(session, &dep);
            self.uses.entry(dep).or_insert_with(|| Use { stamp, users: Default::default() }).users.insert(user);
        }
    }

    /// The files checked against something that changed since the last check
    pub fn changed(&mut self, session: &SessionInfo) -> Vec<SymbolKey> {
        let generation = (session.sync_odoo.js_components.generation(), session.sync_odoo.js_patches.generation());
        if generation == self.seen {
            return vec![];
        }
        self.seen = generation;
        let mut out = vec![];
        for (dep, entry) in self.uses.iter_mut() {
            let stamp = session.sync_odoo.js_components.stamp(session, dep);
            if stamp != entry.stamp {
                entry.stamp = stamp;
                out.extend(entry.users.iter_valid(session.st()));
            }
        }
        out
    }
}
